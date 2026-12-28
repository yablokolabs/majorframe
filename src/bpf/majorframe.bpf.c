// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
/*
 * Major Frame's scheduler. It has the machines' processors (the VMMs' vCPU threads) and no other thread: it runs with
 * SCX_OPS_SWITCH_PARTIAL, and the agent moves those threads to SCHED_EXT. What virtax itself runs on the host stays
 * with the kernel's own scheduler, which goes before this one.
 */
#include "kernel.h"
#include <bpf/bpf_helpers.h>
#include <bpf/bpf_tracing.h>

char _license[] SEC("license") = "GPL";

typedef u64 mf_u64;
typedef s64 mf_s64;
#define MF_ADD(at, what) ((void)__sync_fetch_and_add(at, what))
#define MF_ADDED(at, what) (__sync_fetch_and_add(at, what) + (what))
#define MF_CAS(at, was, is) __sync_val_compare_and_swap(at, was, is)
#include "policy.h"

#define MAX_CPUS 1024
#define QUEUE 0x4d460000ULL /* the queue of partition n is QUEUE + n */

s32 scx_bpf_create_dsq(u64 dsq_id, s32 node) __ksym;
s32 scx_bpf_task_cpu(const struct task_struct *p) __ksym;
s32 scx_bpf_dsq_nr_queued(u64 dsq_id) __ksym;
void scx_bpf_dsq_insert_vtime(struct task_struct *p, u64 dsq_id, u64 slice, u64 vtime, u64 enq_flags) __ksym;
void scx_bpf_dsq_insert(struct task_struct *p, u64 dsq_id, u64 slice, u64 enq_flags) __ksym;
bool scx_bpf_dsq_move_to_local(u64 dsq_id) __ksym;
void scx_bpf_kick_cpu(s32 cpu, u64 flags) __ksym;
bool scx_bpf_task_set_slice(struct task_struct *p, u64 slice) __ksym;
s32 scx_bpf_pick_idle_cpu(const struct cpumask *cpus_allowed, u64 flags) __ksym;
s32 scx_bpf_select_cpu_dfl(struct task_struct *p, s32 prev_cpu, u64 wake_flags, bool *is_idle) __ksym;

const volatile u32 nr_cpus = 1;
u32 nr_parts = 1;	/* the agent: partitions 0 to nr_parts - 1 may have threads */
u64 clock;		/* see mf_clock() */
char ended[128];	/* why the kernel took this scheduler off, once it has */

struct {
	__uint(type, BPF_MAP_TYPE_ARRAY);
	__uint(map_flags, BPF_F_MMAPABLE); /* the agent sets and reads it in place */
	__uint(max_entries, MF_MAX_PARTS);
	__type(key, u32);
	__type(value, struct mf_part);
} parts SEC(".maps");

/* A VMM's process, and the partition its machine is in. One that is not here is in partition 0. */
struct {
	__uint(type, BPF_MAP_TYPE_HASH);
	__uint(max_entries, 65536);
	__type(key, u32);
	__type(value, u32);
} part_of SEC(".maps");

struct task_ctx {
	u32 part;	/* the partition its last moment was counted in */
	u32 counted;	/* 1: it is one of that partition's runnable threads */
	u64 since;	/* when it last began to run, or to wait */
	u64 ran;	/* what it has run, ns, as its partition counts it */
};
struct {
	__uint(type, BPF_MAP_TYPE_TASK_STORAGE);
	__uint(map_flags, BPF_F_NO_PREALLOC);
	__type(key, int);
	__type(value, struct task_ctx);
} tasks SEC(".maps");

/* What runs on each processor. */
struct running {
	u32 part;	/* its partition + 1; 0 while it is none of ours */
	u64 ran;	/* what the thread had run by its last tick */
};
struct {
	__uint(type, BPF_MAP_TYPE_ARRAY);
	__uint(max_entries, MAX_CPUS);
	__type(key, u32);
	__type(value, struct running);
} on_cpu SEC(".maps");

/* Tells the agent of a new VMM, and of a VMM that has been given a machine: its process, at once. */
struct {
	__uint(type, BPF_MAP_TYPE_RINGBUF);
	__uint(max_entries, 64 * 1024);
} news SEC(".maps");

static __always_inline struct mf_part *part(u32 n)
{
	return bpf_map_lookup_elem(&parts, &n);
}

/* A partition's tenant; the partition itself when that is not to be found. */
static __always_inline struct mf_part *tenant_of(struct mf_part *p)
{
	struct mf_part *t = part(p->tenant);

	return t ? t : p;
}

static __always_inline u32 part_of_task(struct task_struct *p)
{
	u32 tgid = p->tgid, *n = bpf_map_lookup_elem(&part_of, &tgid);

	return n && *n < MF_MAX_PARTS ? *n : 0;
}

static __always_inline struct task_ctx *ctx_of(struct task_struct *p)
{
	return bpf_task_storage_get(&tasks, p, 0, BPF_LOCAL_STORAGE_GET_F_CREATE);
}

static __always_inline void set_on_cpu(u32 part, u64 ran)
{
	u32 cpu = bpf_get_smp_processor_id();
	struct running *at = bpf_map_lookup_elem(&on_cpu, &cpu);

	if (at) {
		at->ran = ran;
		at->part = part;
	}
}

/* How many bits it takes to write v: 0 for 0, and n for everything from 2^(n-1) to under 2^n. */
static __always_inline u32 bits(u64 v)
{
	u32 n = 0;

	if (v >> 32) { n += 32; v >>= 32; }
	if (v >> 16) { n += 16; v >>= 16; }
	if (v >> 8) { n += 8; v >>= 8; }
	if (v >> 4) { n += 4; v >>= 4; }
	if (v >> 2) { n += 2; v >>= 2; }
	return n + (v >> 1 ? 2 : v);
}

/* The partition with threads waiting that goes first, or -1. */
static __always_inline s32 first_waiting(u64 now)
{
	struct mf_part *best = 0, *p;
	s32 found = -1, n;

	bpf_for(n, 0, nr_parts) {
		p = part(n);
		if (!p)
			break;
		mf_roll(p, now);
		if (scx_bpf_dsq_nr_queued(QUEUE + n) <= 0)
			continue;
		if (!best || mf_first(p, tenant_of(p), best, tenant_of(best))) {
			best = p;
			found = n;
		}
	}
	return found;
}

/* Counts the thread in the partition it is in now, if the agent has just told whose machine this is. */
static __always_inline void move(struct task_ctx *t, struct mf_part *to, u32 n, u64 now)
{
	struct mf_part *was;

	if (t->part == n)
		return;
	if (t->counted) {
		was = part(t->part);
		if (was)
			mf_sleeps(was);
		mf_wakes(to, now);
	}
	t->part = n;
	t->ran = to->threads; /* what it ran elsewhere counts for nothing here */
}

SEC("struct_ops/mf_select_cpu")
s32 BPF_PROG(mf_select_cpu, struct task_struct *p, s32 prev_cpu, u64 wake_flags)
{
	bool idle = false;
	s32 cpu = scx_bpf_select_cpu_dfl(p, prev_cpu, wake_flags, &idle);

	if (idle)
		scx_bpf_dsq_insert(p, SCX_DSQ_LOCAL, MF_SLICE, 0);
	return cpu;
}

SEC("struct_ops/mf_enqueue")
void BPF_PROG(mf_enqueue, struct task_struct *p, u64 enq_flags)
{
	u32 n = part_of_task(p), cpu, i;
	struct mf_part *mine = part(n), *mine_t, *its, *its_t, *worst = 0;
	struct task_ctx *t = ctx_of(p);
	u64 now = bpf_ktime_get_ns();
	struct running *at;
	s32 victim = -1, idle, home = scx_bpf_task_cpu(p);

	if (!mine || !t) {
		scx_bpf_dsq_insert(p, SCX_DSQ_GLOBAL, MF_SLICE, enq_flags);
		return;
	}
	mine_t = tenant_of(mine);
	move(t, mine, n, now);
	mf_roll(mine, now);
	mf_catch_up(mine, mine_t, clock);
	t->ran = mf_thread_waits(mine, t->ran);
	scx_bpf_dsq_insert_vtime(p, QUEUE + n, MF_SLICE, t->ran, enq_flags);

	/* A processor that went idle since it was last looked at has not seen this thread. */
	idle = scx_bpf_pick_idle_cpu(p->cpus_ptr, 0);
	if (idle >= 0) {
		scx_bpf_kick_cpu(idle, SCX_KICK_IDLE);
		return;
	}

	/* It waits. Is there a processor whose turn it may cut short? The one with the weakest claim gives way, and
	 * among equals the one it ran on before, where its memory may still be near. */
	bpf_for(i, 0, nr_cpus) {
		cpu = (home + i) % nr_cpus;
		at = bpf_map_lookup_elem(&on_cpu, &cpu);
		if (!at || !at->part)
			continue;
		its = part(at->part - 1);
		if (!its)
			continue;
		its_t = tenant_of(its);
		if (!(at->part - 1 == n ? mf_thread_takes(t->ran, at->ran) : mf_takes(mine, mine_t, its, its_t)))
			continue;
		if (!worst || mf_first(worst, tenant_of(worst), its, its_t)) {
			worst = its;
			victim = cpu;
		}
	}
	if (victim >= 0 && worst) {
		cpu = victim;
		at = bpf_map_lookup_elem(&on_cpu, &cpu);
		if (at)
			at->part = 0; /* taken: the next thread to wake looks elsewhere */
		MF_ADD(&worst->taken, 1);
		scx_bpf_kick_cpu(victim, SCX_KICK_PREEMPT);
	}
}

/* What ran on this processor runs on. */
static __always_inline void keep(struct task_struct *p, struct mf_part *its)
{
	clock = mf_clock(its, tenant_of(its), clock);
	scx_bpf_task_set_slice(p, mf_turn(its));
}

SEC("struct_ops/mf_dispatch")
void BPF_PROG(mf_dispatch, s32 cpu, struct task_struct *prev)
{
	struct mf_part *best, *its = 0;
	u32 n = 0, try;
	s32 found;

	if (prev && (prev->scx.flags & SCX_TASK_QUEUED)) {
		n = part_of_task(prev);
		its = part(n);
	}
	bpf_for(try, 0, 4) {
		found = first_waiting(bpf_ktime_get_ns());
		best = found < 0 ? 0 : part(found);
		if (!best || (its && n != found && mf_first(its, tenant_of(its), best, tenant_of(best)))) {
			if (its)
				keep(prev, its);
			return;
		}
		if (scx_bpf_dsq_move_to_local(QUEUE + found)) {
			clock = mf_clock(best, tenant_of(best), clock);
			return;
		}
		/* Another processor took it: look again. */
	}
}

SEC("struct_ops/mf_runnable")
void BPF_PROG(mf_runnable, struct task_struct *p, u64 enq_flags)
{
	struct task_ctx *t = ctx_of(p);
	struct mf_part *mine;
	u32 n;

	if (!t)
		return;
	t->since = bpf_ktime_get_ns();
	n = part_of_task(p);
	mine = part(n);
	if (!mine)
		return;
	move(t, mine, n, t->since);
	t->counted = 1;
	mf_wakes(mine, t->since);
}

SEC("struct_ops/mf_quiescent")
void BPF_PROG(mf_quiescent, struct task_struct *p, u64 deq_flags)
{
	struct task_ctx *t = ctx_of(p);
	struct mf_part *mine;

	if (!t || !t->counted)
		return;
	t->counted = 0;
	mine = part(t->part);
	if (mine)
		mf_sleeps(mine);
}

SEC("struct_ops/mf_running")
void BPF_PROG(mf_running, struct task_struct *p)
{
	u32 n = part_of_task(p), bucket;
	struct task_ctx *t = ctx_of(p);
	struct mf_part *mine = part(n);
	u64 now = bpf_ktime_get_ns(), us;

	if (!t || !mine)
		return;
	move(t, mine, n, now);
	mf_thread_runs(mine, t->ran);
	set_on_cpu(n + 1, t->ran);
	us = t->since && now > t->since ? (now - t->since) / 1000 : 0;
	MF_ADD(&mine->waited, us * 1000);
	bucket = bits(us);
	MF_ADD(&mine->wait_us_log2[bucket < MF_BUCKETS ? bucket : MF_BUCKETS - 1], 1);
	MF_ADD(&mine->turns, 1);
	t->since = now;
	mf_roll(mine, now);
	mf_catch_up(mine, tenant_of(mine), clock);
	scx_bpf_task_set_slice(p, mf_turn(mine));
}

static __always_inline struct mf_part *charge(struct task_struct *p, u64 now)
{
	struct task_ctx *t = ctx_of(p);
	struct mf_part *mine;

	if (!t)
		return 0;
	mine = part(t->part);
	if (mine && t->since && now > t->since) {
		mf_charge(mine, tenant_of(mine), now - t->since);
		t->ran += now - t->since;
	}
	t->since = now;
	return mine;
}

/* Every tick: count what has run so far, and end the turn if somebody who waits goes before it. */
SEC("struct_ops/mf_tick")
void BPF_PROG(mf_tick, struct task_struct *p)
{
	u64 now = bpf_ktime_get_ns();
	struct mf_part *mine = charge(p, now), *best;
	struct task_ctx *t;
	s32 found;

	if (!mine)
		return;
	mf_roll(mine, now);
	t = ctx_of(p);
	if (t)
		set_on_cpu(t->part + 1, t->ran);
	found = first_waiting(now);
	if (found < 0) {
		clock = mf_clock(mine, tenant_of(mine), clock);
		return;
	}
	best = part(found);
	if (best && best != mine && mf_takes(best, tenant_of(best), mine, tenant_of(mine))) {
		MF_ADD(&mine->taken, 1);
		scx_bpf_task_set_slice(p, 0);
	}
}

SEC("struct_ops/mf_stopping")
void BPF_PROG(mf_stopping, struct task_struct *p, bool runnable)
{
	charge(p, bpf_ktime_get_ns());
	set_on_cpu(0, 0);
	/*
	 * It is not done, and the host's own work takes the processor. With time left of its turn the kernel would keep it
	 * here until that is over; with none it comes to wait in its partition's queue, where any processor can take it.
	 */
	if (runnable)
		scx_bpf_task_set_slice(p, 0);
}

SEC("struct_ops.s/mf_init")
s32 BPF_PROG(mf_init)
{
	s32 n, err;

	bpf_for(n, 0, MF_MAX_PARTS) {
		err = scx_bpf_create_dsq(QUEUE + n, -1);
		if (err)
			return err;
	}
	return 0;
}

SEC("struct_ops/mf_exit")
void BPF_PROG(mf_exit, struct scx_exit_info *info)
{
	bpf_probe_read_kernel_str(ended, sizeof(ended), info->reason);
}

SEC(".struct_ops.link")
struct sched_ext_ops majorframe = {
	.select_cpu = (void *)mf_select_cpu,
	.enqueue = (void *)mf_enqueue,
	.dispatch = (void *)mf_dispatch,
	.tick = (void *)mf_tick,
	.runnable = (void *)mf_runnable,
	.running = (void *)mf_running,
	.stopping = (void *)mf_stopping,
	.quiescent = (void *)mf_quiescent,
	.init = (void *)mf_init,
	.exit = (void *)mf_exit,
	.flags = SCX_OPS_SWITCH_PARTIAL,
	.timeout_ms = 10000,
	.name = "majorframe",
};

static __always_inline bool begins(const char *name, const char *with, u32 length)
{
	u32 i;

	for (i = 0; i < length; i++)
		if (name[i] != with[i])
			return false;
	return true;
}

/* The kernel names a process when it starts a program; a VMM names a thread virtax-cpu-N when it has a machine to run. */
SEC("tp_btf/task_rename")
int BPF_PROG(mf_named, struct task_struct *task, const char *comm)
{
	char name[16] = {};
	u32 *pid;

	bpf_probe_read_kernel_str(name, sizeof(name), comm);
	if (!begins(name, "virtax-vmm", 11) && !begins(name, "virtax-cpu-", 11))
		return 0;
	pid = bpf_ringbuf_reserve(&news, sizeof(*pid), 0);
	if (!pid)
		return 0;
	*pid = task->tgid;
	bpf_ringbuf_submit(pid, 0);
	return 0;
}
