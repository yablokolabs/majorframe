/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/* policy.h for the agent and the tests: the same rules the kernel runs, as functions Rust can call. */
typedef unsigned long long mf_u64;
typedef long long mf_s64;
#define MF_ADD(at, what) (*(at) += (what))
#define MF_ADDED(at, what) (*(at) += (what))
#define MF_CAS(at, was, is) __sync_val_compare_and_swap(at, was, is)
#include "policy.h"

/* Every function but the first and the last takes all partitions, and the number of the one it is about. */
#define P (&parts[n])
#define T(n) (&parts[parts[n].tenant])

unsigned long mf_shim_size(void) { return sizeof(struct mf_part); }
void mf_shim_roll(struct mf_part *parts, unsigned n, mf_u64 now) { mf_roll(P, now); }
void mf_shim_wakes(struct mf_part *parts, unsigned n, mf_u64 now) { mf_wakes(P, now); }
void mf_shim_sleeps(struct mf_part *parts, unsigned n) { mf_sleeps(P); }
int mf_shim_guaranteed(const struct mf_part *parts, unsigned n) { return mf_guaranteed(P); }
void mf_shim_charge(struct mf_part *parts, unsigned n, mf_u64 ns) { mf_charge(P, T(n), ns); }
void mf_shim_catch_up(struct mf_part *parts, unsigned n, mf_u64 clock) { mf_catch_up(P, T(n), clock); }
mf_u64 mf_shim_clock(struct mf_part *parts, unsigned n, mf_u64 clock) { return mf_clock(P, T(n), clock); }
int mf_shim_first(const struct mf_part *parts, unsigned a, unsigned b)
{
	return mf_first(&parts[a], T(a), &parts[b], T(b));
}
int mf_shim_takes(const struct mf_part *parts, unsigned a, unsigned b)
{
	return mf_takes(&parts[a], T(a), &parts[b], T(b));
}
mf_u64 mf_shim_thread_waits(const struct mf_part *parts, unsigned n, mf_u64 thread) { return mf_thread_waits(P, thread); }
void mf_shim_thread_runs(struct mf_part *parts, unsigned n, mf_u64 thread) { mf_thread_runs(P, thread); }
mf_u64 mf_shim_turn(const struct mf_part *parts, unsigned n) { return mf_turn(P); }
int mf_shim_thread_takes(mf_u64 a, mf_u64 b) { return mf_thread_takes(a, b); }
