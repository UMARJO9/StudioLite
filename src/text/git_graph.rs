//! Lane layout for the commit graph.
//!
//! Commits must come in an order where children precede parents (`git log --topo-order`).
//! Each row is drawn in two halves: `top` edges run from the row's upper border to its
//! middle, `bottom` edges from the middle to the lower border.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edge {
    /// Lane indexes.
    pub from: usize,
    pub to: usize,
    pub color: usize,
}

#[derive(Debug, Clone)]
pub struct Row {
    pub lane: usize,
    /// Index of the lane's colour; map it to a palette with `% palette.len()`.
    pub color: usize,
    pub top: Vec<Edge>,
    pub bottom: Vec<Edge>,
}

#[derive(Debug, Default)]
pub struct Layout {
    pub rows: Vec<Row>,
    /// Number of lanes needed by the widest row.
    pub lane_count: usize,
}

#[derive(Clone, Copy)]
struct Lane<'a> {
    /// The commit this lane is heading to.
    hash: &'a str,
    color: usize,
}

struct Lanes<'a> {
    lanes: Vec<Option<Lane<'a>>>,
    next_color: usize,
}

impl<'a> Lanes<'a> {
    /// Takes the leftmost free lane. Returns its index and colour.
    fn allocate(&mut self, hash: &'a str) -> (usize, usize) {
        let color = self.next_color;
        self.next_color += 1;
        let index = self
            .lanes
            .iter()
            .position(Option::is_none)
            .unwrap_or(self.lanes.len());
        self.set(index, hash, color);
        (index, color)
    }

    fn set(&mut self, index: usize, hash: &'a str, color: usize) {
        if index == self.lanes.len() {
            self.lanes.push(None);
        }
        self.lanes[index] = Some(Lane { hash, color });
    }

    fn find(&self, hash: &str) -> Option<(usize, usize)> {
        self.taken()
            .find(|(_, lane)| lane.hash == hash)
            .map(|(i, lane)| (i, lane.color))
    }

    fn taken(&self) -> impl Iterator<Item = (usize, Lane<'a>)> {
        self.lanes
            .iter()
            .enumerate()
            .filter_map(|(i, lane)| lane.map(|lane| (i, lane)))
    }
}

/// `commits` are pairs of a hash and the hashes of its parents.
pub fn layout<'a>(commits: impl IntoIterator<Item = (&'a str, &'a [String])>) -> Layout {
    let mut lanes = Lanes {
        lanes: Vec::new(),
        next_color: 0,
    };
    let mut result = Layout::default();

    for (hash, parents) in commits {
        let mut bottom = Vec::new();
        // The first lane of a child that points at this commit. If nothing above refers to it,
        // the commit is a branch tip and starts a new lane.
        let found = lanes.find(hash);
        let (lane, color) = found.unwrap_or_else(|| lanes.allocate(hash));

        let mut top = Vec::new();
        for (i, l) in lanes.taken() {
            if l.hash != hash {
                top.push(Edge {
                    from: i,
                    to: i,
                    color: l.color,
                });
            } else if found.is_some() {
                top.push(Edge {
                    from: i,
                    to: lane,
                    color: l.color,
                });
            }
        }
        for slot in &mut lanes.lanes {
            if slot.is_some_and(|l| l.hash == hash) {
                *slot = None;
            }
        }

        // Lanes that just pass by this row; `to` may change if a lane is pulled left below.
        let mut passing: Vec<Edge> = lanes
            .taken()
            .map(|(i, l)| Edge {
                from: i,
                to: i,
                color: l.color,
            })
            .collect();

        for (n, parent) in parents.iter().enumerate() {
            if parents[..n].contains(parent) {
                continue;
            }
            let existing = lanes.find(parent);
            let edge = match existing {
                None if n == 0 => {
                    lanes.set(lane, parent, color);
                    Edge {
                        from: lane,
                        to: lane,
                        color,
                    }
                }
                None => {
                    let (to, color) = lanes.allocate(parent);
                    Edge {
                        from: lane,
                        to,
                        color,
                    }
                }
                // The parent is tracked further right: pull that lane over to keep the trunk left.
                Some((index, moved_color)) if n == 0 && index > lane => {
                    lanes.lanes[index] = None;
                    lanes.set(lane, parent, color);
                    match passing.iter_mut().find(|e| e.from == index) {
                        Some(edge) => edge.to = lane,
                        None => bottom.push(Edge {
                            from: index,
                            to: lane,
                            color: moved_color,
                        }),
                    }
                    Edge {
                        from: lane,
                        to: lane,
                        color,
                    }
                }
                // Another lane already leads to this parent: join it.
                Some((to, existing_color)) => Edge {
                    from: lane,
                    to,
                    color: if n == 0 { color } else { existing_color },
                },
            };
            bottom.push(edge);
        }
        bottom.extend(passing);

        while lanes.lanes.last().is_some_and(Option::is_none) {
            lanes.lanes.pop();
        }
        let widest = top
            .iter()
            .chain(&bottom)
            .map(|e| e.from.max(e.to))
            .max()
            .unwrap_or(0);
        result.lane_count = result.lane_count.max(widest.max(lane) + 1);
        result.rows.push(Row {
            lane,
            color,
            top,
            bottom,
        });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lays out commits written as `hash parent parent`.
    fn graph(commits: &[&str]) -> Layout {
        let parsed: Vec<(&str, Vec<String>)> = commits
            .iter()
            .map(|c| {
                let mut words = c.split(' ');
                (words.next().unwrap(), words.map(String::from).collect())
            })
            .collect();
        layout(
            parsed
                .iter()
                .map(|(hash, parents)| (*hash, parents.as_slice())),
        )
    }

    /// Edges as `from>to` strings, order-independent.
    fn shape(edges: &[Edge]) -> String {
        let mut list: Vec<String> = edges
            .iter()
            .map(|e| format!("{}>{}", e.from, e.to))
            .collect();
        list.sort();
        list.join(" ")
    }

    fn lanes(layout: &Layout) -> Vec<usize> {
        layout.rows.iter().map(|r| r.lane).collect()
    }

    #[test]
    fn keeps_a_linear_history_in_one_lane() {
        assert!(graph(&[]).rows.is_empty());
        let g = graph(&["c b", "b a", "a"]);
        assert_eq!((g.lane_count, lanes(&g)), (1, vec![0, 0, 0]));
        assert!(g.rows.iter().all(|r| r.color == g.rows[0].color));
        // The tip has nothing above it, the root has nothing below it.
        assert_eq!(
            (shape(&g.rows[0].top), shape(&g.rows[0].bottom)),
            ("".into(), "0>0".into())
        );
        assert_eq!(
            (shape(&g.rows[2].top), shape(&g.rows[2].bottom)),
            ("0>0".into(), "".into())
        );
    }

    #[test]
    fn opens_a_lane_for_a_merged_branch_and_closes_it_at_the_fork() {
        let g = graph(&["m a b", "b r", "a r", "r"]);
        let [m, b, a, r] = &g.rows[..] else { panic!() };
        assert_eq!((g.lane_count, lanes(&g)), (2, vec![0, 1, 0, 0]));
        assert_eq!(shape(&m.bottom), "0>0 0>1");
        assert_ne!(b.color, m.color);
        assert_eq!(
            (shape(&b.top), shape(&b.bottom)),
            ("0>0 1>1".into(), "0>0 1>1".into())
        );
        assert_eq!(a.color, m.color);
        assert_eq!(shape(&a.bottom), "0>0 1>0");
        assert_eq!((shape(&r.top), shape(&r.bottom)), ("0>0".into(), "".into()));
        // The merge edge has the colour of the merged branch.
        assert_eq!(m.bottom.iter().find(|e| e.to == 1).unwrap().color, b.color);
    }

    #[test]
    fn places_unrelated_branches_side_by_side() {
        let g = graph(&["x2 x1", "y2 y1", "x1 x0", "y1 y0", "x0", "y0"]);
        assert_eq!((g.lane_count, lanes(&g)), (2, vec![0, 1, 0, 1, 0, 1]));
        assert_eq!(
            (shape(&g.rows[2].top), shape(&g.rows[2].bottom)),
            ("0>0 1>1".into(), "0>0 1>1".into())
        );
        assert_eq!(
            (shape(&g.rows[4].bottom), shape(&g.rows[5].top)),
            ("1>1".into(), "1>1".into())
        );
    }

    #[test]
    fn joins_branch_tips_into_their_parent() {
        let g = graph(&["main base", "f1 base", "f2 base", "base root", "root"]);
        // f1 bends into the lane on its left right away, which frees lane 1 for f2.
        assert_eq!((g.lane_count, lanes(&g)), (2, vec![0, 1, 1, 0, 0]));
        assert_eq!(
            (shape(&g.rows[1].bottom), shape(&g.rows[2].bottom)),
            ("0>0 1>0".into(), "0>0 1>0".into())
        );
        assert_ne!(g.rows[1].color, g.rows[2].color);
    }

    #[test]
    fn reuses_lanes_and_keeps_those_of_parents_not_loaded_yet() {
        let g = graph(&["m2 m1 b1", "b1 m1", "m1 m0 a1", "a1 m0", "m0"]);
        assert_eq!((g.lane_count, lanes(&g)), (2, vec![0, 1, 0, 1, 0]));
        assert_ne!(g.rows[1].color, g.rows[3].color);
        assert_eq!(shape(&graph(&["m p1 p2"]).rows[0].bottom), "0>0 0>1");
    }

    #[test]
    fn handles_an_octopus_merge() {
        let g = graph(&["o a b d", "a", "b", "d"]);
        assert_eq!((g.lane_count, lanes(&g)), (3, vec![0, 0, 1, 2]));
        assert_eq!(shape(&g.rows[0].bottom), "0>0 0>1 0>2");
    }
}
