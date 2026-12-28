//! Runs policy.h, the very rules the kernel runs, over simulated processors for simulated minutes: every combination here
//! would take hours on a real host. Around the rules this does what majorframe.bpf.c does at each of its hooks.

use majorframe::{
    admission::{Guarantee, admit},
    policy::{Parts, thread_takes},
};

const STEP: u64 = 100_000; // 0.1 ms
const TICK: u64 = 1_000_000;
const MS: u64 = 1_000_000;

#[derive(Clone, Copy)]
enum Does {
    Spins,
    /// Runs for so long, then sleeps for so long.
    Bursts(u64, u64),
}

struct Thread {
    part: usize,
    does: Does,
    from: u64,
    burst: u64,
    asleep_until: u64,
    since: u64,
    slice: u64,
    ran: u64,
    waits: Vec<u64>,
    state: State,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Asleep,
    Waits,
    Runs(usize),
}

struct Host {
    now: u64,
    clock: u64,
    cpus: Vec<Option<usize>>,
    parts: Parts,
    queues: Vec<std::collections::VecDeque<usize>>,
    threads: Vec<Thread>,
    /// Until when each processor misses its ticks, as one does whose own host is busy, and what picks those times.
    blind: Option<(Vec<u64>, Random)>,
}

impl Host {
    fn new(cpus: usize) -> Self {
        Self {
            now: 100 * MS,
            clock: 0,
            cpus: vec![None; cpus],
            parts: Parts::default(),
            queues: vec![],
            threads: vec![],
            blind: None,
        }
    }

    fn tenant(&mut self, weight: u64) -> usize {
        self.queues.push(Default::default());
        self.parts.tenant(weight)
    }

    fn guaranteed(&mut self, tenant: usize, budget: u64, period: u64) -> usize {
        self.queues.push(Default::default());
        self.parts.guaranteed(tenant, budget, period)
    }

    fn thread(&mut self, part: usize, does: Does, from: u64) {
        let burst = if let Does::Bursts(on, _) = does { on } else { u64::MAX };
        let (from, state) = (self.now + from, State::Asleep);
        self.threads.push(Thread {
            part,
            does,
            from,
            burst,
            asleep_until: from,
            since: 0,
            slice: 0,
            ran: 0,
            waits: vec![],
            state,
        });
    }

    fn first_waiting(&mut self) -> Option<usize> {
        let mut best: Option<usize> = None;
        for n in 0..self.parts.len() {
            self.parts.roll(n, self.now);
            if !self.queues[n].is_empty() && best.is_none_or(|b| self.parts.first(n, b)) {
                best = Some(n);
            }
        }
        best
    }

    fn runs(&mut self, cpu: usize, t: usize) {
        let part = self.threads[t].part;
        self.parts.roll(part, self.now);
        self.parts.catch_up(part, self.clock);
        self.parts.thread_runs(part, self.threads[t].ran);
        let thread = &mut self.threads[t];
        thread.waits.push(self.now - thread.since);
        thread.slice = self.parts.turn(part);
        thread.state = State::Runs(cpu);
        self.cpus[cpu] = Some(t);
    }

    fn enqueue(&mut self, t: usize) {
        let part = self.threads[t].part;
        self.parts.roll(part, self.now);
        self.parts.catch_up(part, self.clock);
        let ran = self.parts.thread_waits(part, self.threads[t].ran);
        (self.threads[t].ran, self.threads[t].since, self.threads[t].state) = (ran, self.now, State::Waits);
        let at = self.queues[part].partition_point(|other| self.threads[*other].ran <= ran);
        self.queues[part].insert(at, t);
    }

    fn dispatch(&mut self, cpu: usize) {
        let prev = self.cpus[cpu];
        let Some(found) = self.first_waiting() else {
            if let Some(t) = prev {
                self.keep(t);
            }
            return;
        };
        if let Some(t) = prev {
            let mine = self.threads[t].part;
            if mine != found && self.parts.first(mine, found) {
                return self.keep(t);
            }
        }
        let next = self.queues[found].pop_front().unwrap();
        self.clock = self.parts.clock(found, self.clock);
        if let Some(t) = prev {
            self.cpus[cpu] = None;
            self.enqueue(t);
        }
        self.runs(cpu, next);
    }

    fn keep(&mut self, t: usize) {
        let part = self.threads[t].part;
        self.clock = self.parts.clock(part, self.clock);
        self.threads[t].slice = self.parts.turn(part);
    }

    fn wake(&mut self, t: usize) {
        let part = self.threads[t].part;
        self.parts.wakes(part, self.now);
        self.threads[t].since = self.now;
        if let Some(cpu) = self.cpus.iter().position(Option::is_none) {
            return self.runs(cpu, t);
        }
        self.enqueue(t);
        let mut worst: Option<(usize, usize)> = None;
        for cpu in 0..self.cpus.len() {
            let runs = &self.threads[self.cpus[cpu].unwrap()];
            let its = runs.part;
            let takes = match its == part {
                true => thread_takes(self.threads[t].ran, runs.ran),
                false => self.parts.takes(part, its),
            };
            if takes && worst.is_none_or(|(_, w)| self.parts.first(w, its)) {
                worst = Some((cpu, its));
            }
        }
        if let Some((cpu, _)) = worst {
            self.dispatch(cpu);
        }
    }

    fn is_blind(&mut self, cpu: usize) -> bool {
        let Some((until, random)) = &mut self.blind else { return false };
        if until[cpu] <= self.now && random.upto(200) == 0 {
            until[cpu] = self.now + (5 + random.upto(60)) * MS;
        }
        until[cpu] > self.now
    }

    fn step(&mut self) {
        for t in 0..self.threads.len() {
            let thread = &self.threads[t];
            if thread.state == State::Asleep && self.now >= thread.asleep_until.max(thread.from) {
                self.wake(t);
            }
        }
        for cpu in 0..self.cpus.len() {
            if self.cpus[cpu].is_none() {
                self.dispatch(cpu);
            }
        }
        self.now += STEP;
        for cpu in 0..self.cpus.len() {
            let Some(t) = self.cpus[cpu] else { continue };
            let part = self.threads[t].part;
            self.parts.charge(part, STEP);
            let thread = &mut self.threads[t];
            thread.ran += STEP;
            thread.slice = thread.slice.saturating_sub(STEP);
            thread.burst -= STEP.min(thread.burst);
            if thread.burst == 0
                && let Does::Bursts(on, off) = thread.does
            {
                (thread.burst, thread.asleep_until, thread.state) = (on, self.now + off, State::Asleep);
                self.cpus[cpu] = None;
                self.parts.sleeps(part);
                self.dispatch(cpu);
            } else if self.now.is_multiple_of(TICK) && !self.is_blind(cpu) {
                self.parts.roll(part, self.now);
                let first = self.first_waiting();
                if first.is_none() {
                    self.clock = self.parts.clock(part, self.clock);
                }
                let taken = first.is_some_and(|b| b != part && self.parts.takes(b, part));
                if taken || self.threads[t].slice == 0 {
                    self.dispatch(cpu);
                }
            }
        }
    }

    /// Runs for so long; answers what part of one processor each partition had.
    fn run(&mut self, ns: u64) -> Vec<f64> {
        let before: Vec<u64> = self.parts.iter().map(|p| p.ran).collect();
        for _ in 0..ns / STEP {
            self.step();
        }
        self.parts.iter().zip(before).map(|(p, was)| (p.ran - was) as f64 / ns as f64).collect()
    }
}

fn near(got: f64, want: f64, by: f64) {
    assert!((got - want).abs() <= by, "got {got:.3}, want {want:.3}");
}

#[test]
fn a_tenant_gets_its_half_whatever_the_other_one_forks() {
    for forks in [0, 1, 5, 50] {
        let mut host = Host::new(2);
        let (a, b) = (host.tenant(100), host.tenant(100));
        for _ in 0..2 {
            host.thread(a, Does::Spins, 0);
        }
        for _ in 0..2 + forks {
            host.thread(b, Does::Spins, 0);
        }
        let had = host.run(5_000 * MS);
        near(had[a], 1.0, 0.03);
        near(had[b], 1.0, 0.03);
    }
}

#[test]
fn nor_among_those_of_its_own_tenant() {
    let mut host = Host::new(2);
    let part = host.tenant(100);
    host.thread(part, Does::Bursts(2 * STEP, 98 * STEP), 0); // less than its even part of the tenant's time
    for _ in 0..40 {
        host.thread(part, Does::Spins, 0);
    }
    host.run(1_000 * MS); // until the many have run more than it has
    host.threads[0].waits.clear();
    host.run(10_000 * MS);
    let waits = &host.threads[0].waits;
    assert!(waits.len() > 900);
    assert!(*waits.iter().max().unwrap() <= 2 * MS, "{:?}", waits.iter().max());
}

#[test]
fn many_partitions_stay_even_when_turns_run_long() {
    let mut host = Host::new(2);
    host.blind = Some((vec![0; 2], Random(7)));
    for n in 0..100 {
        let part = host.tenant(100);
        for _ in 0..1 + n % 3 {
            host.thread(part, Does::Spins, n * 20 * MS);
        }
    }
    host.run(3_000 * MS);
    for had in host.run(20_000 * MS) {
        near(had, 0.02, 0.005);
    }
}

#[test]
fn weights_are_kept_and_what_one_does_not_use_goes_to_the_others() {
    let mut host = Host::new(4);
    let (light, heavy, one) = (host.tenant(100), host.tenant(300), host.tenant(10_000));
    for _ in 0..8 {
        host.thread(light, Does::Spins, 0);
        host.thread(heavy, Does::Spins, 0);
    }
    host.thread(one, Does::Spins, 0); // due nearly everything, with one thread to use it
    let had = host.run(10_000 * MS);
    near(had[one], 1.0, 0.03);
    near(had[light], 0.75, 0.05);
    near(had[heavy], 2.25, 0.05);
}

#[test]
fn a_newcomer_neither_starves_the_others_nor_waits_for_them() {
    for alone in [100 * MS, 20_000 * MS] {
        let mut host = Host::new(2);
        let (old, new) = (host.tenant(100), host.tenant(100));
        for _ in 0..4 {
            host.thread(old, Does::Spins, 0);
            host.thread(new, Does::Spins, alone);
        }
        host.run(alone);
        let had = host.run(500 * MS);
        near(had[old], 1.0, 0.06);
        near(had[new], 1.0, 0.06);
    }
}

#[test]
fn one_that_could_not_use_its_share_is_not_paid_back_later() {
    // `one` has a single thread on four processors for a while, then three more.
    let mut host = Host::new(4);
    let (one, many) = (host.tenant(100), host.tenant(100));
    host.thread(one, Does::Spins, 0);
    for _ in 0..3 {
        host.thread(one, Does::Spins, 10_000 * MS);
    }
    for _ in 0..8 {
        host.thread(many, Does::Spins, 0);
    }
    near(host.run(10_000 * MS)[one], 1.0, 0.03);
    let had = host.run(500 * MS);
    near(had[one], 2.0, 0.12);
    near(had[many], 2.0, 0.12);
}

#[test]
fn a_thread_that_wakes_for_a_moment_waits_little_among_many_that_spin() {
    let mut host = Host::new(2);
    let (quiet, noisy) = (host.tenant(100), host.tenant(100));
    host.thread(quiet, Does::Bursts(MS, 9 * MS), 0);
    for _ in 0..40 {
        host.thread(noisy, Does::Spins, 0);
    }
    host.run(10_000 * MS);
    let waits = &host.threads[0].waits;
    assert!(waits.len() > 900, "{} {waits:?}", waits.len());
    assert!(*waits.iter().max().unwrap() <= 2 * MS, "{:?}", waits.iter().max());
}

/// A small generator with a seed, so that a failure can be run again.
struct Random(u64);
impl Random {
    fn upto(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

#[test]
fn every_guarantee_that_is_admitted_is_kept_in_every_frame() {
    let mut admitted = 0;
    for seed in 1..=300 {
        let mut random = Random(seed * 0x9e37_79b9_7f4a_7c15);
        let cpus = 1 + random.upto(4) as usize;
        let mut host = Host::new(cpus);
        let mut kept = vec![];
        for _ in 0..1 + random.upto(8) {
            let period = [10, 20, 25, 40, 50, 100][random.upto(6) as usize];
            let budget = 1 + random.upto(period);
            let new: Guarantee = format!("{budget}ms/{period}ms").parse().unwrap();
            if admit(cpus, 0.1, &kept, new).is_ok() {
                kept.push(new);
                let tenant = host.tenant(100);
                let part = host.guaranteed(tenant, budget * MS, period * MS);
                host.thread(part, Does::Spins, 0);
            }
        }
        let noise = host.tenant(10_000);
        for _ in 0..random.upto(20) {
            let does = if random.upto(2) == 0 { Does::Spins } else { Does::Bursts(MS, 3 * MS) };
            host.thread(noise, does, random.upto(50) * MS);
        }
        host.run(3_000 * MS);
        for (n, guarantee) in kept.iter().enumerate() {
            let part = &host.parts[2 * n + 1]; // after its tenant's
            admitted += 1;
            assert!(part.frames >= 25, "seed {seed}");
            assert_eq!(
                part.frames_short, 0,
                "seed {seed}: {guarantee} of {kept:?} on {cpus}, of {} frames",
                part.frames
            );
        }
    }
    assert!(admitted > 400, "{admitted}");
}

#[test]
fn a_guarantee_is_a_floor_inside_its_tenants_share_and_not_an_extra() {
    // Tenant one has a guaranteed machine and three others; tenant two has many. Each gets its half.
    let mut host = Host::new(2);
    let (one, two) = (host.tenant(100), host.tenant(100));
    let sure = host.guaranteed(one, 5 * MS, 20 * MS);
    host.thread(sure, Does::Spins, 0);
    for _ in 0..3 {
        host.thread(one, Does::Spins, 0);
    }
    for _ in 0..12 {
        host.thread(two, Does::Spins, 0);
    }
    let had = host.run(10_000 * MS);
    near(had[one] + had[sure], 1.0, 0.03);
    near(had[two], 1.0, 0.03);
    near(had[sure], 0.25, 0.02); // its guarantee, and its even part of the four: the same here
    assert_eq!(host.parts[sure].frames_short, 0);
}

#[test]
fn a_guarantee_larger_than_its_tenants_share_is_kept_and_the_tenants_others_pay() {
    let mut host = Host::new(1);
    let (one, two) = (host.tenant(100), host.tenant(300));
    let sure = host.guaranteed(one, 10 * MS, 20 * MS);
    host.thread(sure, Does::Spins, 0);
    host.thread(one, Does::Spins, 0);
    host.thread(two, Does::Spins, 0);
    let had = host.run(10_000 * MS);
    near(had[sure], 0.5, 0.03);
    near(had[two], 0.5, 0.03);
    assert_eq!(host.parts[sure].frames_short, 0);
}

#[test]
fn whoever_mixes_whatever_no_processor_idles_while_a_thread_waits_and_none_waits_for_long() {
    for seed in 1..=100 {
        let mut random = Random(seed * 0x2545_f491_4f6c_dd1d);
        let mut host = Host::new(1 + random.upto(4) as usize);
        for _ in 0..1 + random.upto(6) {
            let part = host.tenant(10 + random.upto(990));
            for _ in 0..1 + random.upto(5) {
                let does = match random.upto(2) {
                    0 => Does::Spins,
                    _ => Does::Bursts((1 + random.upto(50)) * STEP, (1 + random.upto(100)) * STEP),
                };
                host.thread(part, does, random.upto(200) * MS);
            }
        }
        for _ in 0..20_000 {
            host.step();
            let waiting = host.threads.iter().filter(|t| t.state == State::Waits).count();
            let idle = host.cpus.iter().filter(|c| c.is_none()).count();
            assert!(waiting == 0 || idle == 0, "seed {seed}: {waiting} wait while {idle} idle");
        }
        for t in &host.threads {
            assert!(t.waits.iter().all(|w| *w < 2_500 * MS), "seed {seed}");
            assert!(t.state != State::Waits || host.now - t.since < 2_500 * MS, "seed {seed}");
        }
    }
}
