//! The scheduler in the kernel, and the memory it shares with the agent.

use std::{
    collections::BTreeMap,
    fs, io,
    mem::MaybeUninit,
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd},
    ptr::NonNull,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use libbpf_rs::{
    Link, MapCore, MapFlags, OpenObject, RingBuffer, RingBufferBuilder,
    skel::{OpenSkel, SkelBuilder},
};

use crate::{
    plan::Plan,
    policy::{MAX_PARTS, Part},
};

mod skel {
    #![allow(clippy::all, clippy::pedantic, dead_code)]
    include!(concat!(env!("OUT_DIR"), "/majorframe.skel.rs"));
}

const STATE: &str = "/sys/kernel/sched_ext/state";

pub struct Scheduler {
    skel: skel::MajorframeSkel<'static>,
    news: RingBuffer<'static>,
    heard: std::sync::mpsc::Receiver<u32>,
    parts: Parts,
    /// The VMMs the kernel has been told of.
    told: BTreeMap<u32, u32>,
    /// The scheduler runs until this is dropped, or the agent ends in any way at all.
    _links: Vec<Link>,
}

/// The `parts` map, in memory that the kernel writes at the same time: read and written a word at a time.
struct Parts(NonNull<AtomicU64>);

const WORDS: usize = size_of::<Part>() / 8;

impl Parts {
    fn map(fd: RawFd) -> io::Result<Self> {
        // SAFETY: a new mapping of the whole map, whose size the kernel checks; it stays for as long as the agent runs.
        let at = unsafe {
            let (length, prot) = (MAX_PARTS * size_of::<Part>(), libc::PROT_READ | libc::PROT_WRITE);
            libc::mmap(std::ptr::null_mut(), length, prot, libc::MAP_SHARED, fd, 0)
        };
        if at == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(NonNull::new(at.cast()).expect("a mapping is never at 0")))
    }

    fn words(&self, n: u32) -> &[AtomicU64] {
        assert!((n as usize) < MAX_PARTS);
        // SAFETY: inside the mapping, which is aligned to a page and made of whole words; both sides use atomics.
        unsafe { std::slice::from_raw_parts(self.0.as_ptr().add(n as usize * WORDS), WORDS) }
    }

    fn read(&self, n: u32) -> Part {
        let words: [u64; WORDS] = std::array::from_fn(|i| self.words(n)[i].load(Relaxed));
        // SAFETY: Part is repr(C) and made of 64-bit integers alone, so any words are one.
        unsafe { std::mem::transmute::<[u64; WORDS], Part>(words) }
    }

    fn set(&self, n: u32, offset: usize, value: u64) {
        self.words(n)[offset / 8].store(value, Relaxed);
    }
}

impl Scheduler {
    /// Loads the scheduler and starts it. It has no thread to schedule yet.
    pub fn start() -> Result<Self> {
        let state = fs::read_to_string(STATE)
            .context("this kernel has no sched_ext: Major Frame needs Linux with CONFIG_SCHED_CLASS_EXT")?;
        if state.trim() != "disabled" {
            bail!("another sched_ext scheduler is {}: a kernel runs one at a time", state.trim());
        }
        // The skeleton borrows the object it opens; both live as long as the process.
        let object: &'static mut MaybeUninit<OpenObject> = Box::leak(Box::new(MaybeUninit::uninit()));
        let mut open = skel::MajorframeSkelBuilder::default().open(object)?;
        open.maps.rodata_data.as_mut().context("the scheduler has no constants")?.nr_cpus =
            libbpf_rs::num_possible_cpus()? as u32;
        let mut skel = open.load().context("the kernel refused the scheduler")?;
        let parts = Parts::map(skel.maps.parts.as_fd().as_raw_fd()).context("mapping the partitions")?;
        parts.set(0, std::mem::offset_of!(Part, weight), crate::policy::WEIGHT);

        let (tell, heard) = std::sync::mpsc::channel();
        let mut ring = RingBufferBuilder::new();
        // SAFETY of the lifetime: the ring buffer keeps its own handle on the map.
        let map = libbpf_rs::MapHandle::try_from(&skel.maps.news)?;
        ring.add(Box::leak(Box::new(map)), move |bytes: &[u8]| {
            if let Ok(pid) = bytes.try_into().map(u32::from_ne_bytes) {
                _ = tell.send(pid);
            }
            0
        })?;
        let news = ring.build()?;

        let named = skel.progs.mf_named.attach().context("watching for new machines")?;
        let ops = skel.maps.majorframe.attach_struct_ops().context("starting the scheduler")?;
        Ok(Self { skel, news, heard, parts, told: BTreeMap::new(), _links: vec![ops, named] })
    }

    /// What becomes readable when there is news.
    pub fn news_fd(&self) -> io::Result<OwnedFd> {
        // SAFETY: the ring buffer holds this descriptor open while it is borrowed here.
        unsafe { BorrowedFd::borrow_raw(self.news.epoll_fd()) }.try_clone_to_owned()
    }

    /// The VMMs that have started or been given a machine since this was last asked.
    pub fn news(&self) -> Result<Vec<u32>> {
        self.news.poll(Duration::ZERO)?;
        Ok(self.heard.try_iter().collect())
    }

    /// Why the kernel took the scheduler off, if it has: machines then run on under the kernel's own.
    pub fn ended(&self) -> Option<String> {
        let state = fs::read_to_string(STATE).ok()?;
        if state.trim() != "disabled" {
            return None;
        }
        let bytes = &self.skel.maps.bss_data.as_ref()?.ended;
        let why: Vec<u8> = bytes.iter().map(|b| *b as u8).take_while(|b| *b != 0).collect();
        Some(String::from_utf8_lossy(&why).into_owned())
    }

    pub fn part(&self, n: u32) -> Part {
        self.parts.read(n)
    }

    /// Makes `plan` what the kernel goes by, where `before` was, for these VMMs and the machines they run.
    pub fn apply(&mut self, plan: &Plan, before: &Plan, vmms: &BTreeMap<u32, Option<String>>) -> Result<()> {
        use std::mem::offset_of;
        for (n, partition) in &plan.partitions {
            if before.partitions.get(n).is_none_or(|was| was.owner != partition.owner) && *n != 0 {
                for (word, value) in self.parts.words(*n).iter().enumerate() {
                    if word * 8 != offset_of!(Part, runnable) {
                        value.store(0, Relaxed);
                    }
                }
                _ = value_of_clock(&self.skel).map(|clock| self.parts.set(*n, offset_of!(Part, vtime), clock));
            }
            let (budget, period) =
                partition.guarantee.map_or((0, 0), |g| (g.budget.as_nanos() as u64, g.period.as_nanos() as u64));
            self.parts.set(*n, offset_of!(Part, tenant), partition.tenant.into());
            self.parts.set(*n, offset_of!(Part, weight), partition.weight);
            self.parts.set(*n, offset_of!(Part, budget), 0); // none while its period changes
            self.parts.set(*n, offset_of!(Part, period), period);
            self.parts.set(*n, offset_of!(Part, budget), budget);
        }
        let highest = plan.partitions.keys().chain(before.partitions.keys()).max().copied().unwrap_or(0);
        self.skel.maps.data_data.as_mut().context("the scheduler has no data")?.nr_parts = highest + 1;

        let due: BTreeMap<u32, u32> =
            vmms.iter().map(|(pid, machine)| (*pid, machine.as_deref().map_or(0, |id| plan.of(id)))).collect();
        for (pid, n) in &due {
            if self.told.get(pid) != Some(n) {
                self.skel.maps.part_of.update(&pid.to_ne_bytes(), &n.to_ne_bytes(), MapFlags::ANY)?;
            }
        }
        for pid in self.told.keys().filter(|pid| !due.contains_key(pid)) {
            _ = self.skel.maps.part_of.delete(&pid.to_ne_bytes());
        }
        self.told = due;
        Ok(())
    }
}

fn value_of_clock(skel: &skel::MajorframeSkel<'_>) -> Option<u64> {
    let bss = skel.maps.bss_data.as_ref()?;
    // SAFETY: an aligned word that the kernel writes at the same time.
    Some(unsafe { std::ptr::read_volatile(&raw const bss.clock) })
}
