//! Named system and set ordering, including empty sets.

use super::ScheduleError;
use std::collections::{BTreeSet, HashMap};

/// A system has one graph vertex. A set has entry and exit vertices around all its members.
#[derive(Clone, Copy)]
struct Span {
    /// First vertex of the named item.
    first: usize,
    /// Last vertex of the named item.
    last: usize,
}

/// Named dependencies retained until the schedule is compiled.
#[derive(Default)]
pub(super) struct Graph {
    /// Graph vertex range for each declared name.
    names: HashMap<String, Span>,
    /// Owner of each vertex for cycle diagnostics.
    labels: Vec<String>,
    /// System ordinal, or a virtual set boundary.
    systems: Vec<Option<usize>>,
    /// Unique edges maintained in declaration order.
    outgoing: Vec<Vec<usize>>,
}

impl Graph {
    /// Add a stable vertex for a new system or set boundary.
    fn vertex(&mut self, name: &str, system: Option<usize>) -> usize {
        let index = self.outgoing.len();
        self.labels.push(name.to_owned());
        self.systems.push(system);
        self.outgoing.push(Vec::new());
        index
    }

    /// Declare a named system or set. Empty sets still transmit ordering constraints.
    pub(super) fn declare(
        &mut self,
        name: &str,
        system: Option<usize>,
    ) -> Result<(), ScheduleError> {
        if self.names.contains_key(name) {
            return Err(ScheduleError::Duplicate(name.into()));
        }
        let first = self.vertex(name, system);
        let last = if system.is_none() {
            let exit = self.vertex(name, None);
            self.edge(first, exit);
            exit
        } else {
            first
        };
        self.names.insert(name.into(), Span { first, last });
        Ok(())
    }

    /// Resolve an existing system or set by name.
    fn span(&self, name: &str) -> Result<Span, ScheduleError> {
        self.names
            .get(name)
            .copied()
            .ok_or_else(|| ScheduleError::Unknown(name.into()))
    }

    /// Check that a system or set with this name has been declared.
    pub(super) fn validate(&self, name: &str) -> Result<(), ScheduleError> {
        self.span(name).map(drop)
    }

    /// Add a directed edge once.
    fn edge(&mut self, from: usize, to: usize) {
        if !self.outgoing[from].contains(&to) {
            self.outgoing[from].push(to);
        }
    }

    /// All systems in the source must publish before the target can begin.
    pub(super) fn before(&mut self, source: &str, target: &str) -> Result<(), ScheduleError> {
        let from = self.span(source)?;
        let to = self.span(target)?;
        self.edge(from.last, to.first);
        Ok(())
    }

    /// Place an item inside the entry and exit boundaries of its parent.
    pub(super) fn include(&mut self, member: &str, set: &str) -> Result<(), ScheduleError> {
        let inner = self.span(member)?;
        let outer = self.span(set)?;
        if outer.first == outer.last {
            return Err(ScheduleError::ExpectedSet(set.into()));
        }
        self.edge(outer.first, inner.first);
        self.edge(inner.last, outer.last);
        Ok(())
    }

    /// Find a closed cycle among the vertices left by the topological walk.
    fn cycle(&self, pending: &[usize]) -> Vec<String> {
        // Each remaining vertex has a remaining predecessor. Following those edges
        // must repeat a vertex and excludes nodes that are only downstream of the cycle.
        let mut predecessor = vec![None; pending.len()];
        for (source, targets) in self.outgoing.iter().enumerate() {
            if pending[source] > 0 {
                for &target in targets {
                    predecessor[target] = Some(source);
                }
            }
        }
        let mut position = vec![None; pending.len()];
        let mut path = Vec::new();
        let mut at = pending.iter().position(|&n| n > 0).unwrap();
        let first = loop {
            if let Some(first) = position[at] {
                break first;
            }
            position[at] = Some(path.len());
            path.push(at);
            at = predecessor[at].unwrap();
        };
        let mut names: Vec<_> = path[first..]
            .iter()
            .rev()
            .map(|&v| self.labels[v].clone())
            .collect();
        names.dedup();
        names
    }

    /// Stable Kahn order with a publication boundary for each explicit dependency or data conflict.
    pub(super) fn batches(
        &self,
        conflicts: impl Fn(usize, usize) -> bool,
        publishes: impl Fn(usize) -> bool,
    ) -> Result<Vec<Vec<usize>>, ScheduleError> {
        let mut pending = vec![0usize; self.systems.len()];
        for targets in &self.outgoing {
            for &v in targets {
                pending[v] += 1;
            }
        }
        let mut ready: BTreeSet<_> = (0..pending.len()).filter(|&i| pending[i] == 0).collect();
        let mut earliest = vec![0; pending.len()];
        let mut batches: Vec<Vec<usize>> = Vec::new();
        let mut visited = 0;
        let mut last_publication = 0;
        while let Some(v) = ready.pop_first() {
            visited += 1;
            let mut following = earliest[v];
            if let Some(system) = self.systems[v] {
                let after_conflicts = batches
                    .iter()
                    .rposition(|batch| batch.iter().any(|&other| conflicts(system, other)))
                    .map_or(0, |b| b + 1);
                let mut target = earliest[v].max(after_conflicts);
                if publishes(system) {
                    target = target.max(last_publication);
                    last_publication = target;
                }
                if target == batches.len() {
                    batches.push(Vec::new());
                }
                batches[target].push(system);
                following = target + 1;
            }
            for &next in &self.outgoing[v] {
                earliest[next] = earliest[next].max(following);
                pending[next] -= 1;
                if pending[next] == 0 {
                    ready.insert(next);
                }
            }
        }
        if visited != pending.len() {
            return Err(ScheduleError::Cycle(self.cycle(&pending)));
        }
        Ok(batches)
    }
}
