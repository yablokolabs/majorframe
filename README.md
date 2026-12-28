# Major Frame

**A processor scheduler for virtax. A tenant gets its share of a host's processors whatever its neighbours fork, and a
machine can be guaranteed so many milliseconds in every so many.**

virtax makes forks nearly free, and shares the processors of a host evenly among the threads of all machines. So who
forks more, gets more: on two processors, a tenant with one busy machine beside a tenant who forked one five times is
left with a seventh of the host.

| Tenant a's part of the host, beside | virtax as it comes | with Major Frame |
|---|---:|---:|
| a neighbour's machine and 5 forks of it | 14% | 50% |
| a neighbour's machine and 15 forks of it | 6% | 50% |

Major Frame puts a scheduler of its own under the machines, in the kernel, with
[sched_ext](https://docs.kernel.org/scheduler/sched-ext.html). virtax itself is not changed, and neither are machines.

```console
$ vx machine create "$DISK" --name db --label tenant=a --label majorframe.guarantee=5ms/20ms
$ majorframe top
Major Frame   1.95 of 2 processors run machines

PARTITION               VMS  WEIGHT   CPUS                            SHARE   WAIT P99  FRAMES KEPT
(no tenant)               0     100   0.00                             0.0%      <1 ms
a                         1     100   0.42  █████                     21.7%      <8 ms
b                        16     100   0.98  ████████████              50.0%     <66 ms
a/db                      1     100   0.55  ███████                   28.2%      <4 ms  419/419 at 5ms/20ms
```

[A video of two minutes](docs/majorframe.mp4) shows it run on virtax.

## What it does

- **Shares by tenant.** All machines with the same `tenant` label are one *partition*, and partitions share the host by
  weight. A sixth fork takes its time from the other five, not from the neighbour. What a partition does not use, the
  others get.
- **Guarantees time.** The label `majorframe.guarantee=5ms/20ms` promises a machine 5 ms of a processor in every 20.
  Guarantees go before everything else, the nearest deadline first. One that cannot be kept beside those already given is
  refused by name when the machine arrives, by a [proven bound](src/admission.rs). What a guaranteed machine runs counts as
  its tenant's: a guarantee puts one machine first, and is no way to a larger share.
- **Keeps count.** For each guarantee, how many frames were wanted and how many fell short. For each partition, how long
  its threads waited for a processor. `majorframe top` shows it, and `majorframe status --json` gives it to a program.
- **Gets out of the way.** Only VMMs are scheduled by it; virtax's own services and the rest of the host stay with the
  kernel's scheduler and go first. If the agent is stopped, killed or crashes, or the scheduler ever leaves a thread
  waiting for ten seconds, the kernel takes it off and the machines run on as before.

The idea is ARINC 653's, the standard by which aircraft computers run programs of different makers side by side: each
partition has its time in every *major frame*, whatever the others do.

## How it works

```
 virtax control ──labels──▶ majorframe (agent) ──whose VMM is whose, weights, guarantees──▶ BPF maps
                               ▲        ▲                                                       │
              which machine is this?    └── a VMM started / was given a machine ── tracepoint   ▼
                               │                                                     scheduler (sched_ext)
                        virtax-vmm, virtax-vmm, virtax-vmm … ◀──────── who runs next, and for how long
```

**The scheduler** ([majorframe.bpf.c](src/bpf/majorframe.bpf.c)) keeps one queue for each partition. When a processor is
free it takes two decisions: which partition, and then which of its threads, the one that has run the least. It picks the
partition at that moment and not when the thread came to wait, because what a partition is due changes while its threads
queue. A thread that wakes may cut short the turn of the partition with the weakest claim.

**The rules** ([policy.h](src/bpf/policy.h)) are apart from the kernel code: who goes first, who may cut whom short, what
is owed after a sleep. The scheduler and the tests compile the same file. So the tests run the real rules through
thousands of simulated seconds, in under one.

**The agent** ([agent.rs](src/agent.rs)) finds out whose machine each VMM runs. virtax keeps VMMs spare, and gives one a
machine when it is made or forked, which takes a fraction of a second; so asking once a second would be too late. A
tracepoint tells the agent when a VMM starts its first processor. It then asks that VMM which machine it holds, over the
socket virtax gives it orders on, and asks virtax for the machine's labels. A VMM is scheduled from the moment it starts,
while still spare, and its threads are born scheduled. So a new fork is never outside: until its tenant is known, a matter
of a few milliseconds as a rule and of 113 at worst so far, all such machines together are due one partition's share.

**One guarantee and many.** Earliest deadline first keeps every guarantee on one processor up to the whole of it. On
several it does not: a few short ones can make a long one late. The bound of Goossens, Funk and Baruah says how much can
be promised, and a part of the host (a tenth, unless set) is never promised.

## Measured

On GitHub's own runners (`ubuntu-26.04`, kernel 7.0, 2 processors), on virtax 0.1.25 installed there by
[lab/up.sh](lab/up.sh). Anyone can repeat it with the [lab workflow](.github/workflows/lab.yml). A runner is itself a
virtual machine, and which processor it has is GitHub's choice, so the numbers differ from run to run.

**Shares and requests** ([lab/shares.sh](lab/shares.sh), Intel Xeon 8573C). Tenant a has one machine, tenant b forks. For
its part of the time, a's machine works without a break. For the requests it is a small service instead, asked every 10 ms
for about 1 ms of work. Medians of five runs, with the lowest and highest part in brackets.

| Tenant b has | | Tenant a's part | Half of a's requests within | 99 of 100 within |
|---|---|---:|---:|---:|
| a machine and 5 forks | virtax as it comes | 14% (14 to 15) | 3.0 ms | 9.3 ms |
| | cgroups set by hand | 49% (48 to 49) | 1.4 ms | 3.8 ms |
| | **Major Frame** | 50% (50 to 50) | 1.9 ms | 3.1 ms |
| a machine and 15 forks | virtax as it comes | 6% (6 to 6) | 455 ms | 858 ms |
| | cgroups set by hand | 49% (48 to 49) | 1.3 ms | 3.6 ms |
| | **Major Frame** | 50% (50 to 50) | 1.9 ms | 3.3 ms |

With 15 forks beside it, the service no longer gets the little it needs, and its requests pile up.

Cgroups of equal weight, one for each tenant, share as evenly: the kernel can already weigh one group against another. But
somebody has to make them, and move every fork into its own as it comes; and they give no guarantee that is checked before it
is given and counted after.

**A guarantee** ([lab/guarantee.sh](lab/guarantee.sh), AMD EPYC 9V45). One machine is promised 5 ms in every 20, among twelve
tenants that work without a break.

| | Processors it had | Longest it went without one |
|---|---:|---:|
| virtax as it comes | 0.15 | 19 ms |
| Major Frame, even shares only | 0.15 | 23 ms |
| Major Frame, with the guarantee | 0.29 | 15 ms |

747 of 747 frames were kept. A second machine that asked for 19 ms in every 20 was refused by name. After `kill -9` of the
agent, the machines had 1.96 of the 2 processors, as before it.

**What it costs** ([lab/cost.sh](lab/cost.sh), AMD EPYC 9V45). Machines got 1% less work done with two of them on two
processors, and 3% less with six. Between runs of the same kind it varied by up to 6%.

## Run it

It needs a virtax worker whose kernel has sched_ext (`CONFIG_SCHED_CLASS_EXT`) and its `scx_bpf_task_set_slice`. Linux 7.0
as Ubuntu 26.04 ships it is the only one tried so far. To build it: Rust 1.100, clang, libbpf and libelf.

```sh
sudo apt-get install clang llvm libbpf-dev libelf-dev zlib1g-dev pkg-config
cargo build --release

mf() { sudo env VIRTAX_API="$VIRTAX_API" VIRTAX_API_KEY="$VIRTAX_API_KEY" target/release/majorframe "$@"; }
mf look    # who has the processors now; changes nothing
mf run &   # from here on, tenants have their shares
mf top
```

[packaging/](packaging) has a systemd unit and the settings file, where a tenant can be given more or less than the others.

No virtax at hand? Fork this repository and run the *lab* workflow: it installs virtax on a runner and measures everything
above.

## Tested

```sh
cargo test    # the rules, simulated
CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER=sudo cargo test --test kernel -- --ignored --test-threads 1    # in this kernel
```

- **Simulated:** 300 random sets of guarantees, each of which the bound admits, among random noise on one to four
  processors: every frame of every one is kept. A hundred random mixes: no processor idles while a thread waits.
- **In a real kernel, without virtax:** shares, newcomers, a hundred partitions, guarantees, and what happens when the
  scheduler goes away. One of these tests found the worst fault so far: a guaranteed thread whose processor the host took
  was kept waiting there, and 169 of 500 frames fell short. Now none does.
- **On virtax:** the measurements above, and the agent killed while machines run.

## What it does not do

- The host's own work goes before machines, guarantees included. A machine whose processor the host takes moves to
  another at once; when the host takes them all, frames fall short, and are counted.
- A guarantee is at most one processor, for a machine as a whole. The kernel looks at a running thread once a millisecond,
  so nothing is kept finer than that.
- It does not run all processors of one machine at the same time. A machine with several may spin on a lock that a waiting
  one holds, as under the kernel's own scheduler.
- On one kind of runner (Intel Xeon 8573C), the small service above used about 1 ms more of a processor for each request
  than under cgroups, and half of its requests took half a millisecond longer. On AMD EPYC neither happened
  ([lab/wake.sh](lab/wake.sh) measures it). The cause is not known yet.
- It shares processors only: not memory, disk or network.
- It schedules one worker. It does not tell virtax where to place machines by what is already guaranteed there.
- A machine's labels are the operator's to set. Whoever may set `tenant` on their own machines can choose whose share they
  run on.

## What is new

All of it was written for the virtax holiday hackathon, in December 2026.

[Apache-2.0](LICENSE-APACHE); what runs in the kernel (`src/bpf`) is under that or [GPL-2.0](LICENSE-GPL), as you choose.
