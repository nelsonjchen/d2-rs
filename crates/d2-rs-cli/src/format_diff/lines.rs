// SPDX-License-Identifier: MPL-2.0
// Copyright 2022 The Go Authors. All rights reserved.
// The LCS search follows go-udiff v0.4.2 lcs/{old,common}.go.
// The upstream BSD-3-Clause license is reproduced in THIRD_PARTY_NOTICES.md.

use d2_rs_core::go_sort;
use std::ops::Range;

const SEARCH_LIMIT: usize = 50;

#[derive(Clone, Copy)]
struct Match {
    x: isize,
    y: isize,
    len: isize,
}

pub(super) struct Edit {
    pub before: Range<usize>,
    pub after: Range<usize>,
}

pub(super) fn edits(before: &[&[u8]], after: &[&[u8]]) -> Vec<Edit> {
    let mut edits = Vec::new();
    let mut x = 0;
    let mut y = 0;
    let end = Match {
        x: before.len() as isize,
        y: after.len() as isize,
        len: 0,
    };
    for run in Search::new(before, after)
        .matches()
        .into_iter()
        .chain([end])
    {
        if x < run.x || y < run.y {
            edits.push(Edit {
                before: x as usize..run.x as usize,
                after: y as usize..run.y as usize,
            });
        }
        x = run.x + run.len;
        y = run.y + run.len;
    }
    edits
}

// For each edit distance, record the farthest x reached along each diagonal.
// Only diagonals of the same parity as the edit distance can be reached.
struct Trace(Vec<Vec<isize>>);

impl Trace {
    fn new(x: isize) -> Self {
        Self(vec![vec![x]])
    }

    fn get(&self, depth: usize, diagonal: isize) -> isize {
        self.0[depth][((depth as isize + diagonal) / 2) as usize]
    }

    fn at(&self, depth: usize, diagonal: isize) -> Option<isize> {
        let depth_signed = depth as isize;
        ((-depth_signed..=depth_signed).contains(&diagonal) && (depth_signed + diagonal) % 2 == 0)
            .then(|| self.get(depth, diagonal))
    }
}

struct Search<'a> {
    before: &'a [&'a [u8]],
    after: &'a [&'a [u8]],
    width: isize,
    height: isize,
    delta: isize,
}

impl<'a> Search<'a> {
    fn new(before: &'a [&'a [u8]], after: &'a [&'a [u8]]) -> Self {
        let width = before.len() as isize;
        let height = after.len() as isize;
        Self {
            before,
            after,
            width,
            height,
            delta: width - height,
        }
    }

    fn forward(&self, diagonal: isize, mut x: isize) -> isize {
        let mut y = x - diagonal;
        while x < self.width && y < self.height && self.before[x as usize] == self.after[y as usize]
        {
            x += 1;
            y += 1;
        }
        x
    }

    fn backward(&self, diagonal: isize, mut x: isize) -> isize {
        let mut y = x - (diagonal + self.delta);
        while x > 0 && y > 0 && self.before[(x - 1) as usize] == self.after[(y - 1) as usize] {
            x -= 1;
            y -= 1;
        }
        x
    }

    fn advance_forward(&self, trace: &mut Trace, depth: usize) {
        let limit = depth as isize;
        let previous = &trace.0[depth - 1];
        let mut row = Vec::with_capacity(depth + 1);
        row.push(self.forward(-limit, previous[0]));
        for (i, pair) in previous.windows(2).enumerate() {
            let diagonal = -limit + 2 * (i + 1) as isize;
            row.push(
                self.forward(diagonal, pair[0] + 1)
                    .max(self.forward(diagonal, pair[1])),
            );
        }
        row.push(self.forward(limit, previous[depth - 1] + 1));
        trace.0.push(row);
    }

    fn advance_backward(&self, trace: &mut Trace, depth: usize) {
        let limit = depth as isize;
        let previous = &trace.0[depth - 1];
        let mut row = Vec::with_capacity(depth + 1);
        row.push(self.backward(-limit, previous[0] - 1));
        for (i, pair) in previous.windows(2).enumerate() {
            let diagonal = -limit + 2 * (i + 1) as isize;
            row.push(
                self.backward(diagonal, pair[0])
                    .min(self.backward(diagonal, pair[1] - 1)),
            );
        }
        row.push(self.backward(limit, previous[depth - 1]));
        trace.0.push(row);
    }

    fn matches(&self) -> Vec<Match> {
        let mut forward = Trace::new(self.forward(0, 0));
        let mut backward = Trace::new(self.backward(0, self.width));
        for depth in 0..SEARCH_LIMIT {
            if let Some(diagonal) = self.meeting(&forward, depth, &backward, depth) {
                return self.join(&forward, depth, &backward, depth, diagonal);
            }
            self.advance_forward(&mut forward, depth + 1);
            if let Some(diagonal) = self.meeting(&forward, depth + 1, &backward, depth) {
                return self.join(&forward, depth + 1, &backward, depth, diagonal);
            }
            self.advance_backward(&mut backward, depth + 1);
        }

        // The Go search also stops after 50 edits in each direction and joins
        // the farthest in-bounds partial paths with a greedy overlap repair.
        let diagonal = self.farthest_forward(&forward);
        let mut matches = forward_matches(&forward, SEARCH_LIMIT, diagonal);
        let mut nearest = isize::MAX;
        let mut diagonal = 0;
        for k in diagonals(SEARCH_LIMIT) {
            let x = backward.get(SEARCH_LIMIT, k);
            let y = x - k - self.delta;
            if x >= 0 && y >= 0 && x + y < nearest {
                nearest = x + y;
                diagonal = k;
            }
        }
        matches.extend(self.backward_matches(&backward, SEARCH_LIMIT, diagonal));
        repair(matches)
    }

    fn farthest_forward(&self, trace: &Trace) -> isize {
        let mut farthest = -1;
        let mut diagonal = 0;
        for k in diagonals(SEARCH_LIMIT) {
            let x = trace.get(SEARCH_LIMIT, k);
            let y = x - k;
            if x <= self.width && y <= self.height && x + y > farthest {
                farthest = x + y;
                diagonal = k;
            }
        }
        diagonal
    }

    fn meeting(&self, forward: &Trace, df: usize, backward: &Trace, db: usize) -> Option<isize> {
        let f = df as isize;
        let b = db as isize;
        if (f + b + self.delta) % 2 != 0 {
            return None;
        }
        let mut candidates = ((-f).max(self.delta - b)..=f.min(self.delta + b)).step_by(2);
        let first = candidates.find(|&k| backward.get(db, k - self.delta) <= forward.get(df, k))?;
        // Prefer a shared endpoint or a point on a boundary to a partial
        // overlap, in the same diagonal order as go-udiff.
        std::iter::once(first)
            .chain(candidates)
            .find(|&k| {
                let x = forward.get(df, k);
                let u = backward.get(db, k - self.delta);
                x == u || u == 0 || u - k == 0 || x == self.width || x - k == self.height
            })
            .or(Some(first))
    }

    fn join(
        &self,
        forward: &Trace,
        df: usize,
        backward: &Trace,
        db: usize,
        k: isize,
    ) -> Vec<Match> {
        let x = forward.get(df, k);
        let y = x - k;
        let kb = k - self.delta;
        let u = backward.get(db, kb);
        let v = u - k;

        let prior_forward = df.checked_sub(1);
        let prior_backward = db.checked_sub(1);
        let (front, back) = if x == u {
            (Some((df, k)), Some((db, kb)))
        } else if let Some(d) =
            prior_forward.filter(|&d| u > 0 && forward.at(d, k - 1) == Some(u - 1))
        {
            (Some((d, k - 1)), Some((db, kb)))
        } else if let Some(d) = prior_forward.filter(|&d| v > 0 && forward.at(d, k + 1) == Some(u))
        {
            (Some((d, k + 1)), Some((db, kb)))
        } else if u == 0 || v == 0 {
            (None, Some((db, kb)))
        } else if x == self.width || y == self.height {
            (Some((df, k)), None)
        } else if let Some(d) = prior_backward.filter(|&d| backward.at(d, kb + 1) == Some(x + 1)) {
            (Some((df, k)), Some((d, kb + 1)))
        } else if let Some(d) = prior_backward.filter(|&d| backward.at(d, kb - 1) == Some(x)) {
            (Some((df, k)), Some((d, kb - 1)))
        } else {
            // The two traces overlap inside a matching run. Compute a forward
            // path ending exactly where the backward trace begins.
            let prefix = Self::new(&self.before[..u as usize], &self.after[..v as usize]);
            let mut matches = self.backward_matches(backward, db, kb);
            matches.extend(prefix.initial_matches());
            sort_matches(&mut matches);
            return matches;
        };

        let mut matches =
            front.map_or_else(Vec::new, |(depth, k)| forward_matches(forward, depth, k));
        if let Some((depth, k)) = back {
            matches.extend(self.backward_matches(backward, depth, k));
        }
        sort_matches(&mut matches);
        matches
    }

    fn initial_matches(&self) -> Vec<Match> {
        let mut trace = Trace::new(self.forward(0, 0));
        for depth in 0..=SEARCH_LIMIT {
            if trace.at(depth, self.delta) == Some(self.width) {
                return forward_matches(&trace, depth, self.delta);
            }
            if depth < SEARCH_LIMIT {
                self.advance_forward(&mut trace, depth + 1);
            }
        }
        forward_matches(&trace, SEARCH_LIMIT, self.farthest_forward(&trace))
    }

    fn backward_matches(&self, trace: &Trace, mut depth: usize, mut k: isize) -> Vec<Match> {
        let mut matches = Vec::new();
        let mut x = trace.get(depth, k);
        while x != self.width || x - k - self.delta != self.height {
            let prev = depth.checked_sub(1);
            if let Some(d) = prev.filter(|&d| trace.at(d, k - 1) == Some(x)) {
                depth = d;
                k -= 1;
            } else if let Some(d) = prev.filter(|&d| trace.at(d, k + 1) == Some(x + 1)) {
                depth = d;
                k += 1;
                x += 1;
            } else {
                let y = x - k - self.delta;
                match matches.last_mut() {
                    Some(Match {
                        x: start_x,
                        y: start_y,
                        len,
                    }) if *start_x + *len == x && *start_y + *len == y => {
                        *len += 1;
                    }
                    _ => matches.push(Match { x, y, len: 1 }),
                }
                x += 1;
            }
        }
        matches
    }
}

fn diagonals(depth: usize) -> impl Iterator<Item = isize> {
    let depth = depth as isize;
    (-depth..=depth).step_by(2)
}

fn forward_matches(trace: &Trace, mut depth: usize, mut k: isize) -> Vec<Match> {
    let mut matches = Vec::new();
    let mut x = trace.get(depth, k);
    while x != 0 || x - k != 0 {
        let prev = depth.checked_sub(1);
        if let Some(d) = prev.filter(|&d| trace.at(d, k - 1) == Some(x - 1)) {
            depth = d;
            k -= 1;
            x -= 1;
        } else if let Some(d) = prev.filter(|&d| trace.at(d, k + 1) == Some(x)) {
            depth = d;
            k += 1;
        } else {
            x -= 1;
            let y = x - k;
            match matches.last_mut() {
                Some(Match {
                    x: start_x,
                    y: start_y,
                    len,
                }) if *start_x == x + 1 && *start_y == y + 1 => {
                    *start_x = x;
                    *start_y = y;
                    *len += 1;
                }
                _ => matches.push(Match { x, y, len: 1 }),
            }
        }
    }
    matches.reverse();
    matches
}

fn sort_matches(matches: &mut [Match]) {
    go_sort::sort_by(matches, |a, b| a.x < b.x || (a.x == b.x && a.len > b.len));
}

fn repair(mut matches: Vec<Match>) -> Vec<Match> {
    go_sort::sort_by(&mut matches, |a, b| a.len > b.len);
    let mut selected = Vec::new();
    for mut candidate in matches {
        if selected
            .iter()
            .all(|existing| trim_overlap(existing, &mut candidate))
        {
            selected.push(candidate);
        }
    }
    sort_matches(&mut selected);
    selected
}

fn trim_overlap(existing: &Match, candidate: &mut Match) -> bool {
    for (get_existing, get_candidate) in [(existing.x, candidate.x), (existing.y, candidate.y)] {
        if get_candidate <= get_existing && get_existing < get_candidate + candidate.len {
            candidate.len = get_existing - get_candidate;
        }
        if get_existing <= get_candidate && get_candidate < get_existing + existing.len {
            let trim = get_existing + existing.len - get_candidate;
            candidate.x += trim;
            candidate.y += trim;
            candidate.len -= trim;
        }
        if candidate.len <= 0 {
            return false;
        }
    }
    (candidate.x + candidate.len <= existing.x && candidate.y + candidate.len <= existing.y)
        || (existing.x + existing.len <= candidate.x && existing.y + existing.len <= candidate.y)
}
