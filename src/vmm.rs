//! The VMMs on this host: virtax runs one process for each machine, and keeps a few spare for the next.

use std::{fs, io, path::PathBuf, time::Duration};

use anyhow::{Context, Result};
use tonic::{client::Grpc, codegen::http::uri::PathAndQuery, transport::Endpoint};

/// The kernel's policy number for threads that a BPF scheduler has.
const SCHED_EXT: i32 = 7;

/// The one question the agent asks a VMM, `virtax.vmm.Vmm/Holding`, with the fields of its answer that it reads. virtax
/// says whose machine a process is only here.
mod wire {
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct HoldingRequest {}

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct HoldingAnswer {
        #[prost(message, optional, tag = "2")]
        pub busy: Option<Busy>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Busy {
        #[prost(message, optional, tag = "1")]
        pub holding: Option<Machine>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Machine {
        #[prost(string, tag = "1")]
        pub id: String,
    }
}

/// The ids of the VMM processes that run now.
pub fn all() -> Vec<u32> {
    let Ok(entries) = fs::read_dir("/proc") else {
        return vec![];
    };
    entries.filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok()).filter(|pid| is_vmm(*pid)).collect()
}

pub fn is_vmm(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/comm")).is_ok_and(|comm| comm.trim_end() == "virtax-vmm")
}

/// What the process's threads have run, and waited for a processor, since each began, ns: as the kernel counts it for any
/// scheduler.
pub fn ran_and_waited(pid: u32) -> (u64, u64) {
    let Ok(threads) = fs::read_dir(format!("/proc/{pid}/task")) else { return (0, 0) };
    let counts = threads.filter_map(|thread| {
        let text = fs::read_to_string(thread.ok()?.path().join("schedstat")).ok()?;
        let mut numbers = text.split_whitespace().map(|n| n.parse::<u64>().ok());
        Some((numbers.next()??, numbers.next()??))
    });
    counts.fold((0, 0), |all, one| (all.0 + one.0, all.1 + one.1))
}

/// Gives every thread of the process to the scheduler. Those it starts later are born there.
pub fn adopt(pid: u32) -> io::Result<()> {
    loop {
        let mut moved = false;
        for entry in fs::read_dir(format!("/proc/{pid}/task"))? {
            let Some(tid) = entry?.file_name().to_str().and_then(|t| t.parse::<i32>().ok()) else {
                continue;
            };
            // SAFETY: two system calls that take a thread's number and, for the second, a struct that outlives it.
            let done = unsafe {
                if libc::sched_getscheduler(tid) == SCHED_EXT {
                    continue;
                }
                libc::sched_setscheduler(tid, SCHED_EXT, &libc::sched_param { sched_priority: 0 })
            };
            if done != 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(libc::ESRCH) {
                    continue; // it has just ended
                }
                return Err(error);
            }
            moved = true;
        }
        // A thread may have been started by one that was not moved yet: look again until none is left.
        if !moved {
            return Ok(());
        }
    }
}

/// The id of the machine that the VMM runs; none while it is spare.
pub async fn machine_of(pid: u32) -> Result<Option<String>> {
    let socket = orders(pid).with_context(|| format!("process {pid} does not say where it takes orders"))?;
    let channel = Endpoint::try_from(format!("unix://{}", socket.display()))?
        .connect_timeout(Duration::from_millis(500))
        .timeout(Duration::from_millis(500))
        .connect()
        .await?;
    let mut grpc = Grpc::new(channel);
    grpc.ready().await?;
    let codec = tonic_prost::ProstCodec::<wire::HoldingRequest, wire::HoldingAnswer>::default();
    let path = PathAndQuery::from_static("/virtax.vmm.Vmm/Holding");
    let answer = grpc.unary(tonic::Request::new(wire::HoldingRequest {}), path, codec).await?;
    Ok(answer.into_inner().busy.and_then(|busy| busy.holding).map(|machine| machine.id))
}

/// The socket a VMM was told to take orders on.
fn orders(pid: u32) -> Option<PathBuf> {
    let line = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let mut words = line.split(|b| *b == 0);
    words.find(|w| *w == b"--orders")?;
    Some(PathBuf::from(str::from_utf8(words.next()?).ok()?))
}
