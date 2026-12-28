/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * Every decision Major Frame takes, and nothing else: no kernel types, no helpers. The BPF scheduler
 * (majorframe.bpf.c) and the simulator (tests/simulate.rs, through shim.c) compile this same file, so what the
 * tests try is what the kernel runs.
 *
 * A partition is what processor time is given to: all the machines of one tenant together, or one machine with a
 * guarantee, which is still its tenant's. Two rules, in this order:
 *
 *  1. A partition with a guarantee of `budget` in every `period` that has budget left goes first, the one whose frame
 *     ends soonest before the others (earliest deadline first).
 *  2. The rest goes to the tenant that has had the least for its weight, and there to the partition that has had the
 *     least for each of its threads.
 *
 * Inside a partition, the thread that has run the least goes first.
 *
 * What runs under rule 1 counts under rule 2 as well, and as its tenant's: a guarantee is a floor for one machine inside
 * its tenant's share, and no way to a larger one.
 *
 * Where a function takes p and t, t is p's tenant: the partition p->tenant, which is p itself unless p is a machine with
 * a guarantee.
 */
#ifndef MAJORFRAME_POLICY_H
#define MAJORFRAME_POLICY_H

#define MF_MAX_PARTS 256
#define MF_WEIGHT 100ULL	    /* the weight of a partition nobody gave one */
#define MF_SLICE 2000000ULL	    /* how long one turn is, ns */
#define MF_LAG 20000000ULL	    /* the most a partition can be owed for time it did not ask for, ns */
#define MF_GRAIN 1000000ULL	    /* how much less it must have had to take a processor in the middle of a turn, ns */
#define MF_SHORT_BY 1000000ULL	    /* a frame is short when more than this is left of its budget: one tick, ns */
#define MF_BUCKETS 24

struct mf_part {
	mf_u64 tenant;	/* the number of its tenant's partition */
	mf_u64 vtime;	/* a tenant: what all of it has had, ns, scaled by its weight */
	mf_u64 weight;	/* a tenant */
	mf_u64 inside;	/* a tenant: how far its partitions have come among themselves, by `each` */
	mf_u64 each;	/* what it has had for each of its threads, ns */
	mf_u64 budget;	/* its guarantee, ns in every period; 0 is none */
	mf_u64 period;
	mf_u64 frame;	/* the number of the period it is in, counted from 0 on the clock */
	mf_s64 left;	/* of this frame's budget */
	mf_s64 runnable;	/* its threads that run or want to */
	mf_u64 awake;	/* since when it has had one without a break */
	mf_u64 threads;	/* how far its threads have come among themselves: a clock like the scheduler's, of `thread` */
	/* What follows is only told, never decided on. */
	mf_u64 ran;
	mf_u64 waited;
	mf_u64 turns;
	mf_u64 taken;	/* turns another partition cut short */
	mf_u64 frames;	/* frames it was awake all through */
	mf_u64 frames_short;	/* and did not get its budget in */
	mf_u64 wait_us_log2[MF_BUCKETS];
};

static inline int mf_before(mf_u64 a, mf_u64 b)
{
	return (mf_s64)(a - b) < 0;
}

/* Starts the partition's next frame when its last one is over. */
static inline void mf_roll(struct mf_part *p, mf_u64 now)
{
	mf_u64 was = p->frame, is;

	if (!p->budget || !p->period)
		return;
	is = now / p->period;
	if (was == is || MF_CAS(&p->frame, was, is) != was)
		return; /* the same frame, or another processor has just started it */
	if (p->runnable > 0 && p->awake <= was * p->period) {
		MF_ADD(&p->frames, 1);
		if (p->left > (mf_s64)MF_SHORT_BY)
			MF_ADD(&p->frames_short, 1);
	}
	p->left = p->budget;
}

static inline void mf_wakes(struct mf_part *p, mf_u64 now)
{
	if (MF_ADDED(&p->runnable, 1) == 1)
		p->awake = now;
}

static inline void mf_sleeps(struct mf_part *p)
{
	MF_ADD(&p->runnable, -1);
}

static inline int mf_guaranteed(const struct mf_part *p)
{
	return p->budget && p->left > 0;
}

static inline mf_u64 mf_deadline(const struct mf_part *p)
{
	return (p->frame + 1) * p->period;
}

static inline void mf_charge(struct mf_part *p, struct mf_part *t, mf_u64 ns)
{
	MF_ADD(&t->vtime, ns * MF_WEIGHT / (t->weight ? t->weight : MF_WEIGHT));
	MF_ADD(&p->each, p->runnable > 1 ? ns / (mf_u64)p->runnable : ns);
	MF_ADD(&p->ran, ns);
	if (p->budget)
		MF_ADD(&p->left, -(mf_s64)ns);
}

/* A tenant that slept, or has fewer threads than its share has processors, does not save up what it did not use. */
static inline void mf_catch_up(struct mf_part *p, struct mf_part *t, mf_u64 clock)
{
	if (mf_before(t->vtime, clock - MF_LAG))
		t->vtime = clock - MF_LAG;
	if (mf_before(p->each, t->inside - MF_LAG))
		p->each = t->inside - MF_LAG;
}

/*
 * The clock is how far the tenants that share under rule 2 have come. It goes by the one that goes first, p, because
 * that one has had the least. Going by any other would tell those who wait that they had slept: they would lose what
 * they are owed when somebody else's turn ran long. Nor does time under a guarantee move it.
 */
static inline mf_u64 mf_clock(struct mf_part *p, struct mf_part *t, mf_u64 clock)
{
	if (!mf_guaranteed(p)) {
		if (mf_before(clock, t->vtime))
			clock = t->vtime;
		if (mf_before(t->inside, p->each))
			t->inside = p->each;
	}
	mf_catch_up(p, t, clock);
	return clock;
}

/* Whether a goes before b when a processor is free. */
static inline int mf_first(const struct mf_part *a, const struct mf_part *at, const struct mf_part *b,
			   const struct mf_part *bt)
{
	int ga = mf_guaranteed(a), gb = mf_guaranteed(b);

	if (ga != gb)
		return ga;
	if (ga)
		return mf_before(mf_deadline(a), mf_deadline(b));
	return at == bt ? mf_before(a->each, b->each) : mf_before(at->vtime, bt->vtime);
}

/* Whether a takes the processor from b in the middle of b's turn. */
static inline int mf_takes(const struct mf_part *a, const struct mf_part *at, const struct mf_part *b,
			   const struct mf_part *bt)
{
	if (mf_guaranteed(a) || mf_guaranteed(b))
		return mf_first(a, at, b, bt);
	return at == bt ? mf_before(a->each + MF_GRAIN, b->each) : mf_before(at->vtime + MF_GRAIN, bt->vtime);
}

/*
 * The same among the threads of one partition, whose `thread` is what each has run. A thread that slept is owed no more
 * than the others would be.
 */
static inline mf_u64 mf_thread_waits(const struct mf_part *p, mf_u64 thread)
{
	return mf_before(thread, p->threads - MF_LAG) ? p->threads - MF_LAG : thread;
}

static inline void mf_thread_runs(struct mf_part *p, mf_u64 thread)
{
	if (mf_before(p->threads, thread))
		p->threads = thread;
}

static inline int mf_thread_takes(mf_u64 a, mf_u64 b)
{
	return mf_before(a + MF_GRAIN, b);
}

/* How long a turn may last: never past the budget it runs on. */
static inline mf_u64 mf_turn(const struct mf_part *p)
{
	if (mf_guaranteed(p) && (mf_u64)p->left < MF_SLICE)
		return p->left;
	return MF_SLICE;
}

#endif
