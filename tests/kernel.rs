//! The scheduler in a real kernel, over ordinary processes in place of VMMs, so without virtax. As root, on a kernel with
//! sched_ext: cargo test --release --test kernel -- --ignored --test-threads 1

use std::{
    collections::BTreeMap,
    process::{Child, Command},
    thread::sleep,
    time::{Duration, Instant},
};

use majorframe::{
    plan::{Owner, Partition, Plan},
    policy::Part,
    sched::Scheduler,
    vmm,
};

struct Spinning(Child);
impl Drop for Spinning {
    fn drop(&mut self) {
        _ = self.0.kill();
        _ = self.0.wait();
    }
}

/// Processes that spin, each in the partition of its number.
struct Host {
    scheduler: Scheduler,
    plan: Plan,
    vmms: BTreeMap<u32, Option<String>>,
    spinning: Vec<Spinning>,
}

impl Host {
    fn new(partitions: &[(u64, Option<&str>)]) -> Self {
        let partition = |n: usize, weight: u64, guarantee: Option<&str>| Partition {
            owner: if n == 0 { Owner::Nobody } else { Owner::Tenant(n.to_string()) },
            tenant: n as u32,
            weight,
            guarantee: guarantee.map(|g| g.parse().unwrap()),
            machines: Default::default(),
        };
        let mut plan = Plan::default();
        plan.partitions.insert(0, partition(0, 100, None));
        for (n, (weight, guarantee)) in partitions.iter().enumerate() {
            plan.partitions.insert(n as u32 + 1, partition(n + 1, *weight, *guarantee));
        }
        let mut scheduler = Scheduler::start().unwrap();
        scheduler.apply(&plan, &Plan::default(), &BTreeMap::new()).unwrap();
        Self { scheduler, plan, vmms: BTreeMap::new(), spinning: vec![] }
    }

    fn spin(&mut self, partition: u32, count: usize) {
        for _ in 0..count {
            let child = Command::new("sh").args(["-c", "while :; do :; done"]).spawn().unwrap();
            let (pid, machine) = (child.id(), child.id().to_string());
            self.spinning.push(Spinning(child));
            self.plan.partitions.get_mut(&partition).unwrap().machines.insert(machine.clone());
            self.vmms.insert(pid, Some(machine));
            self.scheduler.apply(&self.plan, &self.plan, &self.vmms).unwrap();
            vmm::adopt(pid).unwrap();
        }
    }

    /// What part of the time that partitions had together each had, over so many seconds.
    fn shares(&self, seconds: u64) -> Vec<f64> {
        let ran = || -> Vec<u64> { self.plan.partitions.keys().map(|n| self.scheduler.part(*n).ran).collect() };
        let (before, begun) = (ran(), Instant::now());
        sleep(Duration::from_secs(seconds));
        let had: Vec<u64> = ran().iter().zip(before).map(|(now, was)| now - was).collect();
        let all: u64 = had.iter().sum();
        println!("{had:?} ns in {:?}", begun.elapsed());
        assert_eq!(self.scheduler.ended(), None);
        had.iter().map(|h| *h as f64 / all as f64).collect()
    }

    fn part(&self, n: u32) -> Part {
        self.scheduler.part(n)
    }
}

fn near(got: f64, want: f64, by: f64) {
    assert!((got - want).abs() <= by, "got {got:.3}, want {want:.3}");
}

fn cpus() -> usize {
    std::thread::available_parallelism().unwrap().get()
}

#[test]
#[ignore = "needs root and a kernel with sched_ext"]
fn partitions_share_by_weight_whatever_they_start() {
    let mut host = Host::new(&[(100, None), (100, None), (200, None)]);
    host.spin(1, cpus());
    host.spin(2, cpus());
    host.spin(3, 5 * cpus());
    sleep(Duration::from_secs(1));
    let had = host.shares(5);
    near(had[1], 0.25, 0.03);
    near(had[2], 0.25, 0.03);
    near(had[3], 0.50, 0.03);
}

#[test]
#[ignore = "needs root and a kernel with sched_ext"]
fn a_newcomer_has_its_share_at_once() {
    let mut host = Host::new(&[(100, None), (100, None)]);
    host.spin(1, 2 * cpus());
    sleep(Duration::from_secs(5));
    host.spin(2, cpus());
    let had = host.shares(2);
    near(had[2], 0.5, 0.05);
}

#[test]
#[ignore = "needs root and a kernel with sched_ext"]
fn a_guarantee_is_kept_among_many_that_spin() {
    let mut host = Host::new(&[(100, Some("5ms/20ms")), (100, None)]);
    host.spin(2, 10 * cpus());
    host.spin(1, 1);
    sleep(Duration::from_secs(1));
    let before = host.part(1);
    host.shares(5);
    let after = host.part(1);
    let (frames, short) = (after.frames - before.frames, after.frames_short - before.frames_short);
    println!("{frames} frames, {short} of them short");
    assert!(frames > 200);
    assert_eq!(short, 0);
}

#[test]
#[ignore = "needs root and a kernel with sched_ext"]
fn a_guaranteed_machine_is_inside_its_tenants_share() {
    let mut host = Host::new(&[(100, None), (100, None), (100, Some("5ms/20ms"))]);
    host.plan.partitions.get_mut(&3).unwrap().tenant = 1;
    host.scheduler.apply(&host.plan, &Plan::default(), &host.vmms).unwrap();
    host.spin(1, cpus());
    host.spin(2, 4 * cpus());
    host.spin(3, 1);
    sleep(Duration::from_secs(1));
    let before = host.part(3).frames_short;
    let had = host.shares(5);
    println!("{had:?}");
    near(had[1] + had[3], 0.5, 0.03);
    near(had[2], 0.5, 0.03);
    assert_eq!(host.part(3).frames_short, before);
}

#[test]
#[ignore = "needs root and a kernel with sched_ext"]
fn a_processor_that_the_host_takes_holds_no_guarantee_up() {
    assert!(cpus() > 1, "needs a second processor to go to");
    let mut host = Host::new(&[(100, Some("5ms/20ms")), (100, None)]);
    host.spin(2, 4 * cpus());
    host.spin(1, 1);
    // The host's own work, on the first processor alone: again and again for longer than a frame.
    let spin = "while :; do n=0; while [ $n -lt 20000 ]; do n=$((n+1)); done; sleep 0.03; done";
    let own = Spinning(Command::new("sh").args(["-c", spin]).spawn().unwrap());
    // SAFETY: a system call that reads the set it is given.
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        libc::CPU_SET(0, &mut set);
        assert_eq!(libc::sched_setaffinity(own.0.id() as i32, size_of_val(&set), &set), 0);
    }
    sleep(Duration::from_secs(1));
    let before = host.part(1);
    println!("{:?}", host.shares(10));
    let after = host.part(1);
    let (frames, short) = (after.frames - before.frames, after.frames_short - before.frames_short);
    println!("{frames} frames, {short} of them short");
    assert!(frames > 400);
    assert!(short * 100 <= frames, "{short} of {frames}");
}

#[test]
#[ignore = "needs root and a kernel with sched_ext"]
fn a_hundred_partitions_all_have_their_turn() {
    let mut host = Host::new(&[(100, None); 100]);
    for n in 1..=100 {
        host.spin(n, 1 + n as usize % 3);
    }
    sleep(Duration::from_secs(1));
    for had in &host.shares(10)[1..] {
        near(*had, 0.01, 0.003);
    }
}

#[test]
#[ignore = "needs root and a kernel with sched_ext"]
fn a_moment_of_work_waits_little_among_many_that_spin() {
    waits_little(2);
}

#[test]
#[ignore = "needs root and a kernel with sched_ext"]
fn nor_among_those_of_its_own_tenant() {
    waits_little(1);
}

/// A thread of partition 1 that wakes for a moment again and again, while many of partition `among` spin.
fn waits_little(among: u32) {
    let mut host = Host::new(&[(100, None), (100, None)]);
    let child = Command::new("sh").args(["-c", "while :; do sleep 0.01; done"]).spawn().unwrap();
    let pid = child.id();
    host.spinning.push(Spinning(child));
    host.plan.partitions.get_mut(&1).unwrap().machines.insert("quiet".into());
    host.vmms.insert(pid, Some("quiet".into()));
    host.scheduler.apply(&host.plan, &host.plan, &host.vmms).unwrap();
    vmm::adopt(pid).unwrap();
    let had = || {
        let text = std::fs::read_to_string(format!("/proc/{pid}/schedstat")).unwrap();
        let mut numbers = text.split_whitespace().map(|n| n.parse::<u64>().unwrap());
        (numbers.nth(1).unwrap(), numbers.next().unwrap()) // what it waited, ns, and its turns
    };
    host.spin(among, 10 * cpus());
    let before = had();
    host.shares(5);
    let after = had();
    let mean = Duration::from_nanos((after.0 - before.0) / (after.1 - before.1));
    println!("{} turns, {mean:?} waited on average", after.1 - before.1);
    assert!(after.1 - before.1 > 100);
    assert!(mean < Duration::from_millis(1), "{mean:?}");
}

#[test]
#[ignore = "needs root and a kernel with sched_ext"]
fn without_the_scheduler_everything_runs_on() {
    let mut host = Host::new(&[(100, None)]);
    host.spin(1, 2);
    sleep(Duration::from_millis(500));
    let pid = host.spinning[0].0.id();
    let Host { scheduler, spinning, .. } = host;
    drop(scheduler);
    let ran = || {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/schedstat")).unwrap();
        stat.split(' ').next().unwrap().parse::<u64>().unwrap()
    };
    let before = ran();
    sleep(Duration::from_secs(1));
    assert!(ran() > before);
    drop(spinning);
}
