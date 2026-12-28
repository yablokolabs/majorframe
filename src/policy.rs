//! `src/bpf/policy.h`, the rules the kernel runs, for the agent and the tests.

pub const MAX_PARTS: usize = 256;
pub const WEIGHT: u64 = 100;
pub const BUCKETS: usize = 24;

/// `struct mf_part`: one partition, as the kernel and the agent share it.
#[repr(C)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Part {
    pub tenant: u64,
    pub vtime: u64,
    pub weight: u64,
    pub inside: u64,
    pub each: u64,
    pub budget: u64,
    pub period: u64,
    pub frame: u64,
    pub left: i64,
    pub runnable: i64,
    pub awake: u64,
    pub threads: u64,
    pub ran: u64,
    pub waited: u64,
    pub turns: u64,
    pub taken: u64,
    pub frames: u64,
    pub frames_short: u64,
    pub wait_us_log2: [u64; BUCKETS],
}

unsafe extern "C" {
    fn mf_shim_size() -> std::ffi::c_ulong;
    fn mf_shim_roll(parts: *mut Part, n: u32, now: u64);
    fn mf_shim_wakes(parts: *mut Part, n: u32, now: u64);
    fn mf_shim_sleeps(parts: *mut Part, n: u32);
    fn mf_shim_guaranteed(parts: *const Part, n: u32) -> i32;
    fn mf_shim_charge(parts: *mut Part, n: u32, ns: u64);
    fn mf_shim_catch_up(parts: *mut Part, n: u32, clock: u64);
    fn mf_shim_clock(parts: *mut Part, n: u32, clock: u64) -> u64;
    fn mf_shim_first(parts: *const Part, a: u32, b: u32) -> i32;
    fn mf_shim_takes(parts: *const Part, a: u32, b: u32) -> i32;
    fn mf_shim_turn(parts: *const Part, n: u32) -> u64;
    fn mf_shim_thread_waits(parts: *const Part, n: u32, thread: u64) -> u64;
    fn mf_shim_thread_runs(parts: *mut Part, n: u32, thread: u64);
    fn mf_shim_thread_takes(a: u64, b: u64) -> i32;
}

/// All partitions of a host, by number: a partition with a guarantee is told apart from its tenant's only by number.
#[derive(Clone, Debug, Default)]
pub struct Parts(Vec<Part>);

impl std::ops::Deref for Parts {
    type Target = [Part];

    fn deref(&self) -> &[Part] {
        &self.0
    }
}

// SAFETY, for every call below: `at` has checked that the partition and its tenant are there. The C side reads and
// writes only those two, whose layout is checked by `the_layouts_agree`, and keeps no pointer to them.
impl Parts {
    /// Adds a tenant's partition; answers its number.
    pub fn tenant(&mut self, weight: u64) -> usize {
        let n = self.0.len();
        self.0.push(Part { tenant: n as u64, weight, ..Part::default() });
        n
    }

    /// Adds a machine of the tenant with a guarantee; answers its partition's number.
    pub fn guaranteed(&mut self, tenant: usize, budget: u64, period: u64) -> usize {
        self.0.push(Part { tenant: tenant as u64, weight: WEIGHT, budget, period, ..Part::default() });
        self.0.len() - 1
    }

    fn at(&self, n: usize) -> u32 {
        assert!((self.0[n].tenant as usize) < self.0.len());
        n as u32
    }

    pub fn roll(&mut self, n: usize, now: u64) {
        unsafe { mf_shim_roll(self.0.as_mut_ptr(), self.at(n), now) }
    }

    pub fn wakes(&mut self, n: usize, now: u64) {
        unsafe { mf_shim_wakes(self.0.as_mut_ptr(), self.at(n), now) }
    }

    pub fn sleeps(&mut self, n: usize) {
        unsafe { mf_shim_sleeps(self.0.as_mut_ptr(), self.at(n)) }
    }

    pub fn has_budget(&self, n: usize) -> bool {
        unsafe { mf_shim_guaranteed(self.0.as_ptr(), self.at(n)) != 0 }
    }

    pub fn charge(&mut self, n: usize, ns: u64) {
        unsafe { mf_shim_charge(self.0.as_mut_ptr(), self.at(n), ns) }
    }

    pub fn catch_up(&mut self, n: usize, clock: u64) {
        unsafe { mf_shim_catch_up(self.0.as_mut_ptr(), self.at(n), clock) }
    }

    /// Partition `n` goes first; answers how far the clock has come.
    pub fn clock(&mut self, n: usize, clock: u64) -> u64 {
        unsafe { mf_shim_clock(self.0.as_mut_ptr(), self.at(n), clock) }
    }

    pub fn first(&self, a: usize, b: usize) -> bool {
        unsafe { mf_shim_first(self.0.as_ptr(), self.at(a), self.at(b)) != 0 }
    }

    pub fn takes(&self, a: usize, b: usize) -> bool {
        unsafe { mf_shim_takes(self.0.as_ptr(), self.at(a), self.at(b)) != 0 }
    }

    /// What a thread of the partition has run, as far as it counts when it comes to wait.
    pub fn thread_waits(&self, n: usize, thread: u64) -> u64 {
        unsafe { mf_shim_thread_waits(self.0.as_ptr(), self.at(n), thread) }
    }

    pub fn thread_runs(&mut self, n: usize, thread: u64) {
        unsafe { mf_shim_thread_runs(self.0.as_mut_ptr(), self.at(n), thread) }
    }

    pub fn turn(&self, n: usize) -> u64 {
        unsafe { mf_shim_turn(self.0.as_ptr(), self.at(n)) }
    }
}

/// Whether a thread that has run `a` takes the processor from one of the same partition that has run `b`.
pub fn thread_takes(a: u64, b: u64) -> bool {
    // SAFETY: two numbers.
    unsafe { mf_shim_thread_takes(a, b) != 0 }
}

/// How large `struct mf_part` is on the C side.
pub fn size_in_c() -> usize {
    unsafe { mf_shim_size() as usize }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_layouts_agree() {
        assert_eq!(size_of::<Part>(), size_in_c());
    }

    /// One tenant with nothing guaranteed, and one with these guarantees: partition 0, 1, and from 2 on.
    fn parts(guarantees: &[(u64, u64)]) -> Parts {
        let mut parts = Parts::default();
        parts.tenant(WEIGHT);
        let tenant = parts.tenant(WEIGHT);
        for (budget, period) in guarantees {
            parts.guaranteed(tenant, *budget, *period);
        }
        parts
    }

    #[test]
    fn a_guarantee_with_budget_left_goes_first_and_the_soonest_deadline_before_the_others() {
        let mut p = parts(&[(5, 100), (5, 1000)]);
        let (share, soon, late) = (0, 2, 3);
        p.roll(soon, 1000);
        p.roll(late, 1000);
        assert!(p.first(soon, late) && !p.first(late, soon));
        assert!(p.first(late, share) && !p.first(share, late));
        p.charge(late, 5);
        assert!(!p.has_budget(late));
        assert!(p.first(share, late), "it has had its budget, and its tenant more than the one that shares");
    }

    #[test]
    fn what_a_guaranteed_machine_runs_counts_as_its_tenants() {
        let mut p = parts(&[(5, 100)]);
        p.roll(2, 1000);
        p.charge(2, 50);
        assert_eq!((p[1].vtime, p[2].vtime), (50, 0));
        assert!(p.first(0, 1), "the tenant's other machines pay for it");
        assert!(p.first(1, 2), "and among the tenant's own, it has had its part");
    }

    #[test]
    fn a_turn_ends_with_the_budget_it_runs_on() {
        let mut p = parts(&[(500_000, 20_000_000)]);
        p.roll(2, 20_000_000);
        assert_eq!(p.turn(2), 500_000);
        p.charge(2, 500_000);
        assert_eq!(p.turn(2), 2_000_000);
    }

    #[test]
    fn a_frame_is_short_only_when_it_was_wanted_and_not_given() {
        let mut p = parts(&[(5_000_000, 20_000_000)]);
        let frames = |p: &Parts| (p[2].frames, p[2].frames_short);
        p.wakes(2, 20_000_000);
        p.roll(2, 20_000_000);
        p.charge(2, 5_000_000);
        p.roll(2, 40_000_000);
        assert_eq!(frames(&p), (1, 0));
        p.charge(2, 1_000_000);
        p.roll(2, 60_000_000);
        assert_eq!(frames(&p), (2, 1));
        p.sleeps(2); // for a moment, in the middle of the frame
        p.wakes(2, 70_000_000);
        p.roll(2, 80_000_000);
        assert_eq!(frames(&p), (2, 1));
    }

    #[test]
    fn a_tenant_that_slept_is_not_owed_the_time_it_slept() {
        let mut p = parts(&[]);
        assert_eq!(p.clock(0, 1_000_000_000), 1_000_000_000);
        assert_eq!(p[0].vtime, 980_000_000);
    }

    #[test]
    fn time_under_a_guarantee_does_not_move_the_clock() {
        let mut p = parts(&[(5_000_000, 20_000_000)]);
        p.charge(1, 900);
        p.roll(2, 20_000_000);
        assert_eq!(p.clock(2, 100), 100);
        p.charge(2, 5_000_000);
        assert_eq!(p.clock(2, 100), 5_000_900);
    }
}
