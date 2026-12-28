//! Tells the scheduler whose machine each VMM runs, for as long as it runs.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, Result, bail};
use tokio::{
    io::unix::AsyncFd,
    signal::unix::{SignalKind, signal},
    task::JoinSet,
    time::{MissedTickBehavior, interval, timeout},
};

use crate::{
    config::Config,
    plan::{Machine, Owner, Plan, plan},
    policy::Part,
    sched::Scheduler,
    status::{self, Arrivals, Partition, Refused, Status},
    vmm,
};

/// Asks these VMMs for the machine each runs, all at once. One that has only just started does not answer yet, and one that
/// is hard pressed may not in time: those are left out, and what was known of them stands.
async fn ask_vmms(pids: impl Iterator<Item = u32>) -> BTreeMap<u32, Option<String>> {
    let asked: JoinSet<_> = pids.map(|pid| async move { Some((pid, vmm::machine_of(pid).await.ok()?)) }).collect();
    asked.join_all().await.into_iter().flatten().collect()
}

async fn ask_virtax(client: &virtax::Client) -> Result<BTreeMap<String, Machine>> {
    let machines = client.machines().list().await?.into_iter();
    let machine = |m: virtax::Machine| Machine { id: m.id.to_string(), name: m.name, labels: m.labels };
    Ok(machines.map(machine).map(|m| (m.id.clone(), m)).collect())
}

/// Who has the processors now, and changes nothing: for `over`, whichever scheduler is in charge.
pub async fn look(config: &Config, over: Duration) -> Result<Status> {
    let cpus = std::thread::available_parallelism()?.get();
    let vmms = ask_vmms(vmm::all().into_iter()).await;
    let machines = ask_virtax(&virtax::Client::from_env().await?).await?;
    let here: Vec<Machine> = vmms.values().flatten().filter_map(|id| machines.get(id).cloned()).collect();
    // Nobody has a guarantee yet, so all of a tenant's machines are seen as one.
    let config = Config { guarantee_label: String::new(), ..config.clone() };
    let plan = plan(&config, cpus, &here, &Plan::default());
    let count = || -> BTreeMap<u32, (u64, u64)> { vmms.keys().map(|pid| (*pid, vmm::ran_and_waited(*pid))).collect() };
    let (before, begun) = (count(), Instant::now());
    tokio::time::sleep(over).await;
    let (after, over) = (count(), begun.elapsed().as_nanos() as f64);
    let mut partitions = vec![];
    for (n, p) in &plan.partitions {
        let its = |id: &Option<String>| id.as_ref().is_some_and(|id| p.machines.contains(id));
        let had = |which: fn(&(u64, u64)) -> u64| -> u64 {
            let pids = vmms.iter().filter(|(_, id)| its(id)).map(|(pid, _)| pid);
            pids.map(|pid| which(&after[pid]).saturating_sub(which(&before[pid]))).sum()
        };
        if p.machines.is_empty() {
            continue;
        }
        partitions.push(Partition {
            number: *n,
            name: match &p.owner {
                Owner::Tenant(tenant) => tenant.clone(),
                _ => "(no tenant)".into(),
            },
            weight: p.weight,
            machines: p.machines.iter().map(|id| machines[id].name.clone()).collect(),
            processors: had(|c| c.0) as f64 / over,
            ran_ns: had(|c| c.0),
            waited_ns: had(|c| c.1),
            ..Partition::default()
        });
    }
    let at = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs();
    Ok(Status { at, processors: cpus, partitions, ..Status::default() })
}

struct Agent {
    config: Config,
    cpus: usize,
    scheduler: Scheduler,
    virtax: Option<virtax::Client>,
    /// Each VMM, by process id, and the machine it runs; none while it is spare.
    vmms: BTreeMap<u32, Option<String>>,
    /// What virtax last said of its machines.
    machines: BTreeMap<String, Machine>,
    asked: Option<Instant>,
    trouble: Option<String>,
    plan: Plan,
    seen: BTreeMap<u32, Part>,
    arrivals: Arrivals,
}

/// Runs until it is told to stop, or the kernel takes the scheduler off.
pub async fn run(config: Config, status_path: &Path) -> Result<()> {
    let scheduler = Scheduler::start()?;
    // SAFETY: an open descriptor of its own, which it closes only when it is dropped.
    let news = unsafe { AsyncFd::register(scheduler.news_fd()?) }?;
    let mut agent = Agent {
        config,
        cpus: std::thread::available_parallelism()?.get(),
        scheduler,
        virtax: None,
        vmms: BTreeMap::new(),
        machines: BTreeMap::new(),
        asked: None,
        trouble: None,
        plan: Plan::default(),
        seen: BTreeMap::new(),
        arrivals: Arrivals::default(),
    };
    agent.sweep().await?;
    println!("majorframe: scheduling the processors of {} VMMs", agent.vmms.len());

    let mut second = interval(Duration::from_secs(1));
    second.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let (mut stop, mut interrupt) = (signal(SignalKind::terminate())?, signal(SignalKind::interrupt())?);
    let mut last = Instant::now();
    loop {
        tokio::select! {
            ready = news.readable() => {
                ready?.clear_ready();
                agent.hear().await?;
            }
            _ = second.tick() => {
                agent.sweep().await?;
                if let Some(why) = agent.scheduler.ended() {
                    bail!("the kernel took the scheduler off ({why}); machines run on under the kernel's own");
                }
                let status = agent.status(last.elapsed());
                last = Instant::now();
                status::write(&status, status_path).context("writing the status")?;
            }
            _ = stop.recv() => break,
            _ = interrupt.recv() => break,
        }
    }
    println!("majorframe: stopped; machines run on under the kernel's own scheduler");
    _ = std::fs::remove_file(status_path);
    Ok(())
}

impl Agent {
    /// A VMM has started, or been given a machine.
    async fn hear(&mut self) -> Result<()> {
        let heard = Instant::now();
        let new: BTreeSet<u32> = self.scheduler.news()?.into_iter().collect();
        self.adopt(&new);
        let arrived = self.ask(new.iter().copied()).await;
        if arrived > 0 {
            let answered = heard.elapsed().as_secs_f64() * 1000.0;
            self.settle(false).await?;
            let ms = heard.elapsed().as_secs_f64() * 1000.0;
            println!(
                "majorframe: {arrived} arrived: its VMM answered after {answered:.1} ms, in its partition after {ms:.1} ms"
            );
            self.arrivals.machines += arrived as u64;
            self.arrivals.last_ms = ms;
            self.arrivals.longest_ms = self.arrivals.longest_ms.max(ms);
        }
        Ok(())
    }

    /// Gives these VMMs to the scheduler.
    fn adopt(&self, pids: &BTreeSet<u32>) {
        for pid in pids.iter().filter(|pid| vmm::is_vmm(**pid)) {
            if let Err(error) = vmm::adopt(*pid)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                eprintln!("majorframe: VMM {pid} stays with the kernel's own scheduler: {error}");
            }
        }
    }

    /// Asks these VMMs for their machines; answers how many have one that they were not known to have.
    async fn ask(&mut self, pids: impl Iterator<Item = u32>) -> usize {
        let answers = ask_vmms(pids.filter(|pid| vmm::is_vmm(*pid))).await;
        let new = |(pid, machine): &(&u32, &Option<String>)| machine.is_some() && self.vmms.get(pid) != Some(machine);
        let arrived = answers.iter().filter(new).count();
        self.vmms.extend(answers);
        arrived
    }

    /// Makes good what the news missed: once a second, everything is looked at as if for the first time.
    async fn sweep(&mut self) -> Result<()> {
        let now: BTreeSet<u32> = vmm::all().into_iter().collect();
        self.vmms.retain(|pid, _| now.contains(pid));
        // A VMM whose machine is known is asked again now and then: it may have given it up and been given another.
        let all = self.asked.is_none_or(|at| at.elapsed() > Duration::from_secs(5));
        let spare = |pid: &u32| !self.vmms.get(pid).is_some_and(Option::is_some);
        let asked: Vec<u32> = now.iter().copied().filter(|pid| all || spare(pid)).collect();
        self.ask(asked.into_iter()).await;
        self.settle(all).await?;
        self.adopt(&now); // last, so that at the start every machine comes straight into its own partition
        Ok(())
    }

    /// Works out who is due what, and has the kernel go by it.
    async fn settle(&mut self, ask: bool) -> Result<()> {
        let unknown = self.vmms.values().flatten().any(|id| !self.machines.contains_key(id));
        // After trouble, virtax is asked at most once a second, so that its absence never holds the agent up.
        let rested = self.trouble.is_none() || self.asked.is_none_or(|at| at.elapsed() > Duration::from_secs(1));
        if ask || (unknown && rested) {
            self.asked = Some(Instant::now());
            self.trouble = match timeout(Duration::from_secs(2), self.ask_virtax()).await {
                Ok(Ok(())) => None,
                Ok(Err(error)) => Some(format!("{error:#}")),
                Err(_) => Some("no answer in 2 seconds".into()),
            };
        }
        // A machine that virtax has not told of yet has no labels: it is nobody's until then.
        let nameless = |id: &String| Machine { id: id.clone(), ..Machine::default() };
        let here: Vec<Machine> = self
            .vmms
            .values()
            .flatten()
            .map(|id| self.machines.get(id).cloned().unwrap_or_else(|| nameless(id)))
            .collect();
        let new = plan(&self.config, self.cpus, &here, &self.plan);
        self.scheduler.apply(&new, &self.plan, &self.vmms)?;
        for (n, partition) in &new.partitions {
            if self.plan.partitions.get(n).is_none_or(|was| was.owner != partition.owner) {
                self.seen.remove(n);
            }
        }
        self.plan = new;
        Ok(())
    }

    async fn ask_virtax(&mut self) -> Result<()> {
        let client = match &self.virtax {
            Some(client) => client.clone(),
            None => self.virtax.insert(virtax::Client::from_env().await?).clone(),
        };
        self.machines = ask_virtax(&client).await?;
        Ok(())
    }

    fn name_of(&self, id: &str) -> String {
        match self.machines.get(id) {
            Some(machine) if !machine.name.is_empty() => machine.name.clone(),
            _ => id.to_owned(),
        }
    }

    fn status(&mut self, since: Duration) -> Status {
        let mut partitions = vec![];
        for (n, p) in &self.plan.partitions {
            let now = self.scheduler.part(*n);
            let before = self.seen.insert(*n, now.clone()).unwrap_or_default();
            if p.machines.is_empty() && now.ran == before.ran {
                continue;
            }
            partitions.push(Partition {
                number: *n,
                name: match &p.owner {
                    Owner::Nobody => "(no tenant)".into(),
                    Owner::Tenant(tenant) => tenant.clone(),
                    Owner::Machine(id) => match self.plan.partitions.get(&p.tenant).map(|tenant| &tenant.owner) {
                        Some(Owner::Tenant(tenant)) => format!("{tenant}/{}", self.name_of(id)),
                        _ => self.name_of(id),
                    },
                },
                weight: p.weight,
                guarantee: p.guarantee.map(|g| g.to_string()),
                machines: p.machines.iter().map(|id| self.name_of(id)).collect(),
                processors: now.ran.saturating_sub(before.ran) as f64 / since.as_nanos() as f64,
                wait_p99_us: status::p99_us(&now, &before),
                ran_ns: now.ran,
                waited_ns: now.waited,
                turns: now.turns,
                cut_short: now.taken,
                frames: now.frames,
                frames_short: now.frames_short,
            });
        }
        let refused = self.plan.refused.iter();
        Status {
            at: SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs(),
            processors: self.cpus,
            trouble: self.trouble.clone(),
            partitions,
            refused: refused.map(|(id, why)| Refused { machine: self.name_of(id), why: why.clone() }).collect(),
            arrivals: self.arrivals.clone(),
        }
    }
}
