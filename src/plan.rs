//! Which partition each machine is in: worked out from the machines alone, and from where they were before.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    admission::{Guarantee, admit},
    config::Config,
    policy::{MAX_PARTS, WEIGHT},
};

/// A machine on this host, as virtax tells of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Machine {
    pub id: String,
    pub name: String,
    pub labels: BTreeMap<String, String>,
}

/// Who a partition is for.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Owner {
    /// Machines with no tenant, and those that have only just started: together they are due what one tenant is.
    Nobody,
    Tenant(String),
    /// One machine with a guarantee, by its id. It is still its tenant's.
    Machine(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Partition {
    pub owner: Owner,
    /// The number of its tenant's partition: its own, unless it is one machine's.
    pub tenant: u32,
    pub weight: u64,
    pub guarantee: Option<Guarantee>,
    /// The ids of its machines.
    pub machines: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    /// By the number the kernel knows each by; 0 is always there.
    pub partitions: BTreeMap<u32, Partition>,
    /// Machines whose guarantee is not kept, and why.
    pub refused: BTreeMap<String, String>,
}

impl Plan {
    pub fn of(&self, machine: &str) -> u32 {
        self.partitions.iter().find(|(_, p)| p.machines.contains(machine)).map_or(0, |(n, _)| *n)
    }
}

/// The plan for `machines`. A partition keeps its number, and a guarantee once given is not taken back for a later one.
pub fn plan(config: &Config, cpus: usize, machines: &[Machine], before: &Plan) -> Plan {
    let mut refused = BTreeMap::new();
    let mut kept: BTreeMap<&str, Guarantee> = BTreeMap::new();
    let had = |m: &Machine| before.partitions.values().any(|p| p.owner == Owner::Machine(m.id.clone()));
    let mut asking: Vec<&Machine> =
        machines.iter().filter(|m| m.labels.contains_key(&config.guarantee_label)).collect();
    asking.sort_by_key(|m| (!had(m), &m.id));
    for m in asking {
        let given: Vec<Guarantee> = kept.values().copied().collect();
        let answer = m.labels[&config.guarantee_label]
            .parse::<Guarantee>()
            .and_then(|new| admit(cpus, config.host_share, &given, new).map(|()| new));
        match answer {
            Ok(guarantee) => _ = kept.insert(&m.id, guarantee),
            Err(why) => _ = refused.insert(m.id.clone(), why),
        }
    }

    let tenant_of = |m: &Machine| match m.labels.get(&config.tenant_label) {
        Some(tenant) if !tenant.is_empty() => Owner::Tenant(tenant.clone()),
        _ => Owner::Nobody,
    };
    // Tenants and their machines; a tenant whose only machine is guaranteed has a partition with none in it.
    let mut owners: BTreeMap<Owner, BTreeSet<String>> = BTreeMap::from([(Owner::Nobody, BTreeSet::new())]);
    for m in machines {
        owners.entry(tenant_of(m)).or_default();
        let owner = if kept.contains_key(m.id.as_str()) { Owner::Machine(m.id.clone()) } else { tenant_of(m) };
        owners.entry(owner).or_default().insert(m.id.clone());
    }

    // Tenants come before machines in the order of owners, so a machine always finds its tenant's number.
    let mut numbers: BTreeMap<Owner, u32> = BTreeMap::from([(Owner::Nobody, 0)]);
    numbers.extend(
        before.partitions.iter().filter(|(_, p)| owners.contains_key(&p.owner)).map(|(n, p)| (p.owner.clone(), *n)),
    );
    let mut taken: BTreeSet<u32> = numbers.values().chain(before.partitions.keys()).copied().collect();
    let mut partitions: BTreeMap<u32, Partition> = BTreeMap::new();
    for (owner, mut ids) in owners {
        // A number just given up is not used again at once: its last threads may still be on their way out.
        let number = numbers.get(&owner).copied().or_else(|| (1..MAX_PARTS as u32).find(|n| !taken.contains(n)));
        let its_tenant = match &owner {
            Owner::Machine(id) => machines.iter().find(|m| m.id == *id).map(|m| numbers[&tenant_of(m)]),
            _ => number,
        };
        let Some(number) = number else {
            // There is no number left. The tenant's machines are nobody's then, and a machine is its tenant's.
            if let Owner::Machine(id) = &owner {
                refused.insert(id.clone(), format!("this host has {} partitions already", MAX_PARTS - 1));
            }
            let instead = its_tenant.unwrap_or(0);
            numbers.insert(owner, instead);
            partitions.get_mut(&instead).expect("tenants come first").machines.append(&mut ids);
            continue;
        };
        taken.insert(number);
        numbers.insert(owner.clone(), number);
        let weight = match &owner {
            Owner::Tenant(tenant) => config.weights.get(tenant).copied().unwrap_or(WEIGHT),
            _ => WEIGHT,
        };
        let guarantee = match &owner {
            Owner::Machine(id) => kept.get(id.as_str()).copied(),
            _ => None,
        };
        let tenant = its_tenant.unwrap_or(number);
        partitions.insert(number, Partition { owner, tenant, weight, guarantee, machines: ids });
    }
    Plan { partitions, refused }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(id: &str, labels: &[(&str, &str)]) -> Machine {
        let labels = labels.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Machine { id: id.into(), name: id.into(), labels }
    }

    fn planned(machines: &[Machine], before: &Plan) -> Plan {
        plan(&Config::default(), 2, machines, before)
    }

    #[test]
    fn all_of_a_tenants_machines_are_one_partition() {
        let machines = [
            machine("m1", &[("tenant", "a")]),
            machine("m2", &[("tenant", "b")]),
            machine("m3", &[("tenant", "b")]),
            machine("m4", &[]),
            machine("m5", &[("tenant", "")]),
        ];
        let plan = planned(&machines, &Plan::default());
        assert_eq!(plan.partitions.len(), 3);
        assert_eq!(plan.of("m2"), plan.of("m3"));
        assert_ne!(plan.of("m1"), plan.of("m2"));
        assert_eq!((plan.of("m4"), plan.of("m5")), (0, 0));
    }

    #[test]
    fn a_partition_keeps_its_number_and_a_given_up_one_rests() {
        let (a, b, c) =
            (machine("m1", &[("tenant", "z")]), machine("m2", &[("tenant", "b")]), machine("m3", &[("tenant", "c")]));
        let first = planned(&[a.clone(), b.clone()], &Plan::default());
        let second = planned(&[a.clone(), c.clone()], &first);
        assert_eq!(first.of("m1"), second.of("m1"));
        assert_ne!(first.of("m2"), second.of("m3"));
        let third = planned(&[a, c, b], &second);
        assert_eq!(third.of("m2"), first.of("m2"), "free by now");
    }

    #[test]
    fn a_guarantee_once_given_is_not_taken_for_a_later_one() {
        let one = machine("m9", &[("tenant", "a"), ("majorframe.guarantee", "16ms/20ms")]);
        let two = machine("m1", &[("tenant", "a"), ("majorframe.guarantee", "16ms/20ms")]);
        let first = planned(std::slice::from_ref(&one), &Plan::default());
        assert!(first.refused.is_empty());
        let second = planned(&[two, one], &first);
        assert_eq!(second.partitions[&second.of("m9")].owner, Owner::Machine("m9".into()));
        assert_eq!(
            second.partitions[&second.of("m1")].owner,
            Owner::Tenant("a".into()),
            "it still runs, as its tenant's"
        );
        assert!(second.refused.contains_key("m1"));
        assert_eq!(second.partitions[&second.of("m9")].tenant, second.of("m1"), "both are tenant a's");
    }

    #[test]
    fn a_tenant_has_a_partition_though_its_only_machine_is_guaranteed() {
        let sure = machine("m1", &[("tenant", "a"), ("majorframe.guarantee", "5ms/20ms")]);
        let plan = planned(&[sure], &Plan::default());
        let its = &plan.partitions[&plan.of("m1")];
        assert_ne!(its.tenant, plan.of("m1"));
        assert_eq!(plan.partitions[&its.tenant].owner, Owner::Tenant("a".into()));
    }

    #[test]
    fn more_tenants_than_there_are_numbers_share_the_first() {
        let machines: Vec<_> = (0..300).map(|n| machine(&format!("m{n}"), &[("tenant", &format!("t{n}"))])).collect();
        let plan = planned(&machines, &Plan::default());
        assert_eq!(plan.partitions.len(), MAX_PARTS);
        assert_eq!(plan.partitions.values().map(|p| p.machines.len()).sum::<usize>(), 300);
    }
}
