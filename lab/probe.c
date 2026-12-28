/* SPDX-License-Identifier: Apache-2.0 */
/*
 * A small service inside a machine: a request comes every 10 ms and takes about 1 ms of processor time to answer. Prints
 * how long the answers took from when each request was due, in microseconds, so time spent waiting for a processor of
 * the host counts. usage: probe SECONDS ROUNDS, where
 * probe rounds prints how many ROUNDS take 1 ms on a quiet host.
 *
 * probe work SECONDS: works without a break and prints how many ROUNDS it got done in each second.
 *
 * probe gaps SECONDS: spins instead, and prints when it did not run, as seen by its own clock: the longest time without a
 * processor, and the part of one it had.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static long long now(void)
{
	struct timespec t;

	clock_gettime(CLOCK_MONOTONIC, &t);
	return t.tv_sec * 1000000000LL + t.tv_nsec;
}

static void work(long rounds)
{
	for (volatile long i = 0; i < rounds; i++)
		;
}

static long rounds_in_1ms(void)
{
	long long best = 1LL << 62, at;

	for (int i = 0; i < 200; i++) { /* the fastest try is the one nobody interrupted */
		at = now();
		work(100000);
		at = now() - at;
		best = at < best ? at : best;
	}
	return 100000 * 1000000.0 / best;
}

static int by_size(const void *a, const void *b)
{
	long long x = *(const long long *)a, y = *(const long long *)b;

	return (x > y) - (x < y);
}

static int gaps(int seconds)
{
	long long begun = now(), end = begun + seconds * 1000000000LL, last = begun, at, gap, longest = 0, lost = 0;

	while (last < end) {
		at = now();
		gap = at - last;
		if (gap > 100000) { /* 0.1 ms: no single turn of this loop takes that */
			lost += gap;
			longest = gap > longest ? gap : longest;
		}
		last = at;
	}
	printf("{\"longest_gap_us\": %lld, \"cpus\": %.3f}\n", longest / 1000, 1 - (double)lost / (last - begun));
	return 0;
}

static int throughput(int seconds)
{
	long long begun = now(), end = begun + seconds * 1000000000LL, done = 0;

	for (; now() < end; done += 100000)
		work(100000);
	printf("{\"rounds_per_s\": %.0f}\n", done * 1e9 / (now() - begun));
	return 0;
}

int main(int argc, char **argv)
{
	if (argc > 2 && !strcmp(argv[1], "work"))
		return throughput(atoi(argv[2]));
	if (argc > 2 && !strcmp(argv[1], "gaps"))
		return gaps(atoi(argv[2]));

	if (argc > 1 && !strcmp(argv[1], "rounds")) {
		printf("%ld\n", rounds_in_1ms());
		return 0;
	}
	if (argc < 3)
		return 2;

	int n = atoi(argv[1]) * 100, i;
	long rounds = atol(argv[2]);
	long long *took = malloc(n * sizeof(*took)), due;

	due = now() + 10000000;
	for (i = 0; i < n; i++, due += 10000000) {
		struct timespec t = { due / 1000000000, due % 1000000000 };

		if (now() < due)
			clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, &t, 0);
		work(rounds);
		took[i] = (now() - due) / 1000;
	}
	qsort(took, n, sizeof(*took), by_size);
	printf("{\"requests\": %d, \"p50_us\": %lld, \"p99_us\": %lld, \"longest_us\": %lld}\n", n, took[n / 2],
	       took[n * 99 / 100], took[n - 1]);
	return 0;
}
