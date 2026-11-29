//! Graph algorithms over nodes numbered `0..node_count` and `(source, target)` edge pairs.
//!
//! These replace the networkx calls of the original implementation. All of
//! them are iterative, so large or deeply chained graphs cannot overflow the
//! stack, and all of them are deterministic.

use std::collections::HashSet;

use serde::Serialize;

/// Strongly connected components (Tarjan). Each component is sorted ascending;
/// components come out in reverse topological order.
pub fn strongly_connected_components(
    node_count: usize,
    edges: &[(usize, usize)],
) -> Vec<Vec<usize>> {
    let neighbours = adjacency_lists(node_count, edges);
    let mut search = TarjanSearch {
        visit_order: vec![None; node_count],
        low_link: vec![0; node_count],
        on_stack: vec![false; node_count],
        stack: Vec::new(),
        frames: Vec::new(),
        next_order: 0,
    };
    let mut components = Vec::new();

    for start in 0..node_count {
        if search.visit_order[start].is_some() {
            continue;
        }
        search.discover(start);

        while let Some(frame) = search.frames.last_mut() {
            let node = frame.node;
            if let Some(&neighbour) = neighbours[node].get(frame.next_neighbour) {
                frame.next_neighbour += 1;
                match search.visit_order[neighbour] {
                    None => search.discover(neighbour),
                    Some(order) if search.on_stack[neighbour] => {
                        search.low_link[node] = search.low_link[node].min(order);
                    }
                    Some(_) => {}
                }
                continue;
            }
            search.frames.pop();
            if let Some(parent) = search.frames.last() {
                search.low_link[parent.node] =
                    search.low_link[parent.node].min(search.low_link[node]);
            }
            if Some(search.low_link[node]) == search.visit_order[node] {
                components.push(search.pop_component(node));
            }
        }
    }
    components
}

struct TarjanFrame {
    node: usize,
    next_neighbour: usize,
}

struct TarjanSearch {
    visit_order: Vec<Option<usize>>,
    low_link: Vec<usize>,
    on_stack: Vec<bool>,
    stack: Vec<usize>,
    frames: Vec<TarjanFrame>,
    next_order: usize,
}

impl TarjanSearch {
    fn discover(&mut self, node: usize) {
        self.visit_order[node] = Some(self.next_order);
        self.low_link[node] = self.next_order;
        self.next_order += 1;
        self.stack.push(node);
        self.on_stack[node] = true;
        self.frames.push(TarjanFrame {
            node,
            next_neighbour: 0,
        });
    }

    fn pop_component(&mut self, root: usize) -> Vec<usize> {
        let mut component = Vec::new();
        loop {
            let member = self
                .stack
                .pop()
                .expect("the root of a component is on the stack");
            self.on_stack[member] = false;
            component.push(member);
            if member == root {
                break;
            }
        }
        component.sort_unstable();
        component
    }
}

/// Every elementary cycle of the directed graph (Johnson's algorithm), self-loops included.
///
/// Each cycle starts at its smallest node and the list is sorted, so the
/// output does not depend on edge order. Duplicate edges are ignored.
///
/// The number of cycles can grow exponentially with the density of a strongly
/// connected component; callers analysing large, tangled graphs should expect that.
pub fn simple_cycles(node_count: usize, edges: &[(usize, usize)]) -> Vec<Vec<usize>> {
    let neighbours = adjacency_lists(node_count, edges);
    let predecessors = adjacency_lists(
        node_count,
        &edges
            .iter()
            .map(|&(source, target)| (target, source))
            .collect::<Vec<_>>(),
    );
    let mut cycles = Vec::new();
    let mut allowed = vec![true; node_count];
    let mut blocked = vec![false; node_count];
    let mut blocked_by: Vec<HashSet<usize>> = vec![HashSet::new(); node_count];

    // Johnson: for each start node, in ascending order, enumerate the cycles
    // through it that use only nodes greater than it, within its strongly
    // connected component of that subgraph.
    for start in 0..node_count {
        let forward = reachable(start, &neighbours, &allowed);
        let backward = reachable(start, &predecessors, &allowed);
        let component: Vec<bool> = forward
            .iter()
            .zip(&backward)
            .map(|(&ahead, &behind)| ahead && behind)
            .collect();
        for node in 0..node_count {
            if component[node] {
                blocked[node] = false;
                blocked_by[node].clear();
            }
        }
        cycles_through(
            start,
            &neighbours,
            &component,
            &mut blocked,
            &mut blocked_by,
            &mut cycles,
        );
        allowed[start] = false;
    }
    cycles.sort();
    cycles
}

/// Johnson's `CIRCUIT` procedure, iteratively: every cycle through `start` inside `component`.
fn cycles_through(
    start: usize,
    neighbours: &[Vec<usize>],
    component: &[bool],
    blocked: &mut [bool],
    blocked_by: &mut [HashSet<usize>],
    cycles: &mut Vec<Vec<usize>>,
) {
    struct Frame {
        node: usize,
        next_neighbour: usize,
        found_cycle: bool,
    }

    let mut path = vec![start];
    blocked[start] = true;
    let mut frames = vec![Frame {
        node: start,
        next_neighbour: 0,
        found_cycle: false,
    }];

    while let Some(frame) = frames.last_mut() {
        let node = frame.node;
        let mut component_neighbours = neighbours[node]
            .iter()
            .filter(|&&neighbour| component[neighbour]);
        if let Some(&neighbour) = component_neighbours.nth(frame.next_neighbour) {
            frame.next_neighbour += 1;
            if neighbour == start {
                cycles.push(path.clone());
                frame.found_cycle = true;
            } else if !blocked[neighbour] {
                blocked[neighbour] = true;
                path.push(neighbour);
                frames.push(Frame {
                    node: neighbour,
                    next_neighbour: 0,
                    found_cycle: false,
                });
            }
            continue;
        }

        let found_cycle = frame.found_cycle;
        frames.pop();
        path.pop();
        if found_cycle {
            unblock(node, blocked, blocked_by);
        } else {
            for &neighbour in neighbours[node]
                .iter()
                .filter(|&&neighbour| component[neighbour])
            {
                blocked_by[neighbour].insert(node);
            }
        }
        if let Some(parent) = frames.last_mut() {
            parent.found_cycle |= found_cycle;
        }
    }
}

fn unblock(node: usize, blocked: &mut [bool], blocked_by: &mut [HashSet<usize>]) {
    let mut pending = vec![node];
    while let Some(current) = pending.pop() {
        if blocked[current] {
            blocked[current] = false;
            pending.extend(blocked_by[current].drain());
        }
    }
}

fn reachable(start: usize, neighbours: &[Vec<usize>], allowed: &[bool]) -> Vec<bool> {
    let mut seen = vec![false; neighbours.len()];
    if !allowed[start] {
        return seen;
    }
    seen[start] = true;
    let mut pending = vec![start];
    while let Some(node) = pending.pop() {
        for &neighbour in &neighbours[node] {
            if allowed[neighbour] && !seen[neighbour] {
                seen[neighbour] = true;
                pending.push(neighbour);
            }
        }
    }
    seen
}

/// Sorted, de-duplicated successor lists.
fn adjacency_lists(node_count: usize, edges: &[(usize, usize)]) -> Vec<Vec<usize>> {
    let mut neighbours = vec![Vec::new(); node_count];
    for &(source, target) in edges {
        neighbours[source].push(target);
    }
    for list in &mut neighbours {
        list.sort_unstable();
        list.dedup();
    }
    neighbours
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Position {
    pub x: f64,
    pub y: f64,
}

/// Optimal distance between nodes, as passed to networkx (`k=0.9`) by the original.
const SPRING_OPTIMAL_DISTANCE: f64 = 0.9;
/// Iteration count, as passed to networkx (`iterations=120`) by the original.
const SPRING_ITERATIONS: usize = 120;
/// networkx's default convergence threshold.
const SPRING_THRESHOLD: f64 = 1e-4;
const MINIMUM_DISTANCE: f64 = 0.01;

/// Force-directed layout (Fruchterman–Reingold, as networkx's `spring_layout`).
///
/// Edges attract in both directions regardless of orientation. Starting
/// positions come from `seed`, so the same input always gives the same layout.
/// Coordinates are centred on the origin and scaled into `[-1, 1]`.
pub fn spring_layout(node_count: usize, edges: &[(usize, usize)], seed: u64) -> Vec<Position> {
    let mut connected = vec![HashSet::new(); node_count];
    for &(source, target) in edges {
        if source != target {
            connected[source].insert(target);
            connected[target].insert(source);
        }
    }

    let mut random = SplitMix64::new(seed);
    let mut positions: Vec<[f64; 2]> = (0..node_count)
        .map(|_| [random.next_unit(), random.next_unit()])
        .collect();

    if node_count > 1 {
        let extent = |axis: usize| {
            let values = positions.iter().map(|position| position[axis]);
            values.clone().fold(f64::MIN, f64::max) - values.fold(f64::MAX, f64::min)
        };
        let mut temperature = extent(0).max(extent(1)) * 0.1;
        let cooling = temperature / (SPRING_ITERATIONS + 1) as f64;
        let squared_distance = SPRING_OPTIMAL_DISTANCE * SPRING_OPTIMAL_DISTANCE;

        for _ in 0..SPRING_ITERATIONS {
            let mut total_movement = 0.0;
            let displacements: Vec<[f64; 2]> = (0..node_count)
                .map(|node| {
                    let mut displacement = [0.0, 0.0];
                    for other in 0..node_count {
                        if other == node {
                            continue;
                        }
                        let delta = [
                            positions[node][0] - positions[other][0],
                            positions[node][1] - positions[other][1],
                        ];
                        let distance = delta[0].hypot(delta[1]).max(MINIMUM_DISTANCE);
                        let attraction = if connected[node].contains(&other) {
                            distance / SPRING_OPTIMAL_DISTANCE
                        } else {
                            0.0
                        };
                        let force = squared_distance / (distance * distance) - attraction;
                        displacement[0] += delta[0] * force;
                        displacement[1] += delta[1] * force;
                    }
                    displacement
                })
                .collect();
            for (position, displacement) in positions.iter_mut().zip(&displacements) {
                let length = displacement[0].hypot(displacement[1]).max(MINIMUM_DISTANCE);
                let step = [
                    displacement[0] * temperature / length,
                    displacement[1] * temperature / length,
                ];
                position[0] += step[0];
                position[1] += step[1];
                total_movement += step[0].hypot(step[1]);
            }
            temperature -= cooling;
            if total_movement / (node_count as f64) < SPRING_THRESHOLD {
                break;
            }
        }
    }

    rescale(&mut positions);
    positions
        .into_iter()
        .map(|[x, y]| Position { x, y })
        .collect()
}

/// Centre on the origin and scale so the largest absolute coordinate is 1.
fn rescale(positions: &mut [[f64; 2]]) {
    if positions.is_empty() {
        return;
    }
    let count = positions.len() as f64;
    for axis in 0..2 {
        let mean = positions.iter().map(|position| position[axis]).sum::<f64>() / count;
        for position in positions.iter_mut() {
            position[axis] -= mean;
        }
    }
    let largest = positions
        .iter()
        .flat_map(|position| position.iter().map(|value| value.abs()))
        .fold(0.0, f64::max);
    if largest > 0.0 {
        for position in positions.iter_mut() {
            position[0] /= largest;
            position[1] /= largest;
        }
    }
}

/// SplitMix64: a tiny, well-distributed generator, enough for starting positions.
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut value = self.state;
        value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        value ^ (value >> 31)
    }

    /// Uniform in `[0, 1)`.
    fn next_unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn components_group_mutually_reachable_nodes() {
        // 0 ⇄ 1 → 2 → 3 → 2, 4 isolated, 5 with a self-loop.
        let edges = [(0, 1), (1, 0), (1, 2), (2, 3), (3, 2), (5, 5)];
        let mut components = strongly_connected_components(6, &edges);
        components.sort();
        assert_eq!(components, vec![vec![0, 1], vec![2, 3], vec![4], vec![5]]);
    }

    #[test]
    fn components_survive_long_chains() {
        let node_count = 200_000;
        let mut edges: Vec<(usize, usize)> =
            (0..node_count - 1).map(|node| (node, node + 1)).collect();
        edges.push((node_count - 1, 0));
        let components = strongly_connected_components(node_count, &edges);
        assert_eq!(components.len(), 1);
        assert_eq!(components[0].len(), node_count);
    }

    #[test]
    fn cycles_are_enumerated_once_and_normalised() {
        let edges = [
            (0, 1),
            (1, 0),
            (0, 2),
            (2, 2),
            (3, 1),
            (1, 2),
            (2, 0),
            (0, 1),
        ];
        assert_eq!(
            simple_cycles(4, &edges),
            vec![vec![0, 1], vec![0, 1, 2], vec![0, 2], vec![2]]
        );
    }

    #[test]
    fn complete_graph_cycle_count_matches_theory() {
        // A complete directed graph on 4 nodes has 6 + 8 + 6 = 20 elementary cycles.
        let edges: Vec<(usize, usize)> = (0..4)
            .flat_map(|source| {
                (0..4)
                    .filter(move |&target| target != source)
                    .map(move |target| (source, target))
            })
            .collect();
        assert_eq!(simple_cycles(4, &edges).len(), 20);
    }

    #[test]
    fn acyclic_graphs_have_no_cycles() {
        assert!(simple_cycles(3, &[(0, 1), (1, 2), (0, 2)]).is_empty());
        assert!(simple_cycles(0, &[]).is_empty());
    }

    #[test]
    fn layout_is_deterministic_and_bounded() {
        let edges = [(0, 1), (1, 2), (2, 0), (3, 4)];
        let first = spring_layout(5, &edges, 7);
        assert_eq!(first, spring_layout(5, &edges, 7));
        assert_ne!(first, spring_layout(5, &edges, 8));
        assert!(
            first
                .iter()
                .all(|position| position.x.abs() <= 1.0 && position.y.abs() <= 1.0)
        );
        assert!(
            first
                .iter()
                .any(|position| position.x.abs() == 1.0 || position.y.abs() == 1.0)
        );
    }

    #[test]
    fn layout_of_trivial_graphs() {
        assert!(spring_layout(0, &[], 0).is_empty());
        assert_eq!(spring_layout(1, &[], 0), vec![Position { x: 0.0, y: 0.0 }]);
    }
}
