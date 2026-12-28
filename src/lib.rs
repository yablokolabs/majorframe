//! Major Frame: a processor scheduler for the machines of a virtax worker.
//!
//! The scheduler itself is `src/bpf/majorframe.bpf.c` and runs in the kernel. This is its agent: it tells the scheduler
//! whose machine each VMM runs, and what each tenant is due.

pub mod admission;
pub mod agent;
pub mod config;
pub mod plan;
pub mod policy;
pub mod sched;
pub mod status;
pub mod vmm;
