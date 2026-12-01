// SPDX-License-Identifier: MPL-2.0
//! Source-shaped D2 v0.10.1 ASCII target artist. No compilation or layout.
use d2_rs_render::target::TargetDiagram;
use serde_json::Value;

const FW: f64 = 9.75;
const FH: f64 = 18.0;

fn cell_limit_error(max_cells: usize) -> String {
    format!("text canvas exceeds limit of {max_cells} cells")
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}
fn number(v: &Value, key: &str) -> f64 {
    v[key].as_f64().unwrap_or_default()
}
fn integer(v: &Value, key: &str) -> i64 {
    v.get(key).map(json_i64).unwrap_or(0)
}
fn json_i64(v: &Value) -> i64 {
    v.as_i64()
        .unwrap_or_else(|| v.as_f64().unwrap_or(0.0) as i64)
}
fn values(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn round(v: f64) -> i64 {
    v.round() as i64
}

#[derive(Clone, Copy)]
struct Chars {
    standard: bool,
}
impl Chars {
    fn glyph(self, c: char) -> char {
        if !self.standard {
            return c;
        }
        match c {
            '┌' | '┐' | '└' | '┘' | '┬' | '┤' | '├' | '┴' => '+',
            '╭' | '╮' => '.',
            '╰' | '╯' => '\'',
            '─' | '‾' => '-',
            '│' | '▏' | '▕' => '|',
            '╱' => '/',
            '╲' => '\\',
            '╳' => 'X',
            '☁' => '@',
            '●' => 'o',
            '⬭' => 'O',
            '▲' => '^',
            '▶' => '>',
            '▼' => 'v',
            '◀' => '<',
            '`' => '~',
            _ => c,
        }
    }
}

struct Canvas {
    rows: Vec<Vec<char>>,
    chars: Chars,
    labels_above: std::collections::BTreeMap<i64, Vec<(i64, String)>>,
}
impl Canvas {
    fn new(width: i64, height: i64, chars: Chars, max_cells: usize) -> Result<Self, String> {
        if max_cells > 0
            && (width <= 0 || height <= 0 || width as u64 > max_cells as u64 / height as u64)
        {
            return Err(cell_limit_error(max_cells));
        }
        let width = usize::try_from(width).map_err(|_| "negative ASCII canvas width")?;
        let height = usize::try_from(height).map_err(|_| "negative ASCII canvas height")?;
        // asciicanvas.New allocates the dense grid; zero max_cells leaves it
        // unrestricted, as the CLI renders TXT.
        width
            .checked_mul(height)
            .ok_or("ASCII canvas size overflow")?;
        Ok(Self {
            rows: vec![vec![' '; width]; height],
            chars,
            labels_above: Default::default(),
        })
    }
    fn inside(&self, x: i64, y: i64) -> bool {
        y >= 0
            && (y as usize) < self.rows.len()
            && x >= 0
            && (x as usize) < self.rows[y as usize].len()
    }
    fn set(&mut self, x: i64, y: i64, c: char) {
        if self.inside(x, y) {
            self.rows[y as usize][x as usize] = c;
        }
    }
    fn paint(&mut self, x: i64, y: i64, c: char) {
        self.set(x, y, self.chars.glyph(c));
    }
    fn get(&self, x: i64, y: i64) -> Option<char> {
        self.inside(x, y).then(|| self.rows[y as usize][x as usize])
    }
    fn width(&self) -> i64 {
        self.rows.first().map(|row| row.len() as i64).unwrap_or(0)
    }
    fn height(&self) -> i64 {
        self.rows.len() as i64
    }
    fn label(&mut self, x: i64, y: i64, value: &str) {
        // The start cell must itself be in bounds before any line is painted.
        if !self.inside(x, y) {
            return;
        }
        for (line_no, line) in value.split('\n').enumerate() {
            for (offset, c) in line.chars().enumerate() {
                self.set(x + offset as i64, y + line_no as i64, c);
            }
        }
    }
    fn label_above(&mut self, x: i64, y: i64, text: &str) {
        self.labels_above
            .entry(y)
            .or_default()
            .push((x, text.into()));
    }
    // Insert caption rows only at serialization, preserving all route coordinates.
    fn rows_with_labels(&self) -> (Vec<Vec<char>>, std::collections::BTreeSet<usize>) {
        let mut rows = Vec::new();
        let mut label_rows = std::collections::BTreeSet::new();
        let vertical = self.chars.glyph('│');
        for (y, row) in self.rows.iter().enumerate() {
            if let Some(labels) = self.labels_above.get(&(y as i64)) {
                let guides: Vec<char> = row
                    .iter()
                    .enumerate()
                    .map(|(x, &cell)| {
                        if cell == vertical
                            || (cell != ' ' && self.get(x as i64, y as i64 - 1) == Some(vertical))
                        {
                            vertical
                        } else {
                            ' '
                        }
                    })
                    .collect();
                for (x, text) in labels {
                    for line in text.split('\n') {
                        let mut caption = guides.clone();
                        for (offset, c) in line.chars().enumerate() {
                            let col = x + offset as i64;
                            if col >= 0 && (col as usize) < caption.len() {
                                caption[col as usize] = c;
                            }
                        }
                        label_rows.insert(rows.len());
                        rows.push(caption);
                    }
                }
            }
            rows.push(row.clone());
        }
        (rows, label_rows)
    }
    fn finish(&self, max_cells: usize) -> Result<String, String> {
        let width = self.rows.first().map_or(0, Vec::len);
        if max_cells > 0 && width > 0 {
            // Charge every caption line before expanding the grid, even if it is later trimmed.
            let height = self.rows.len();
            let mut remaining_rows = (max_cells / width)
                .checked_sub(height)
                .ok_or_else(|| cell_limit_error(max_cells))?;
            for (_, labels) in self.labels_above.range(0..height as i64) {
                for (_, label) in labels {
                    remaining_rows = remaining_rows
                        .checked_sub(label.split('\n').count())
                        .ok_or_else(|| cell_limit_error(max_cells))?;
                }
            }
        }
        let expanded = (!self.labels_above.is_empty()).then(|| self.rows_with_labels());
        let rows = expanded.as_ref().map_or(&self.rows, |(rows, _)| rows);
        if rows.is_empty() {
            return Ok(String::new());
        }
        let nonempty = |row: &Vec<char>| row.iter().any(|c| !c.is_whitespace());
        let start = rows.iter().position(nonempty).unwrap_or(0);
        let end = rows.iter().rposition(nonempty).unwrap_or(rows.len() - 1);
        let width = rows[0].len();
        let occupied = |x: usize| {
            rows[start..=end]
                .iter()
                .any(|row| row.get(x).is_some_and(|c| *c != ' '))
        };
        let left = (0..width).find(|x| occupied(*x)).unwrap_or(0);
        let right = (0..width).rfind(|x| occupied(*x)).unwrap_or(0);
        let mut output = String::new();
        let mut previous: Option<(Vec<usize>, char)> = None;
        for (index, row) in rows.iter().enumerate().take(end + 1).skip(start) {
            let line: String = row
                .iter()
                .skip(left)
                .take(right.saturating_sub(left) + 1)
                .collect();
            let mut columns = Vec::new();
            let mut kind = None;
            let mut only_routes = !expanded
                .as_ref()
                .is_some_and(|(_, labels)| labels.contains(&index));
            for (offset, c) in line.char_indices() {
                if c == self.chars.glyph('│') || c == self.chars.glyph('─') {
                    columns.push(offset);
                    if let Some(old) = kind {
                        if old != c {
                            only_routes = false;
                            break;
                        }
                    } else {
                        kind = Some(c);
                    }
                } else if c != ' ' {
                    only_routes = false;
                }
            }
            let pattern = kind
                .filter(|_| only_routes && !columns.is_empty())
                .map(|kind| (columns, kind));
            if pattern.is_some() && pattern == previous {
                continue;
            }
            previous = pattern;
            output.push_str(&line);
            output.push('\n');
        }
        Ok(output)
    }
}

fn label_y(y: i64, bottom: i64, height: i64, position: &str) -> i64 {
    if position.contains("OUTSIDE") {
        if position.contains("BOTTOM") {
            bottom + 1
        } else if position.contains("TOP") {
            y - 1
        } else {
            -1
        }
    } else if position.contains("TOP") {
        y + 1
    } else if position.contains("MIDDLE") {
        y + height / 2
    } else if position.contains("BOTTOM") {
        bottom - 1
    } else {
        -1
    }
}
fn adjust_width(width: i64, label: &str) -> i64 {
    if label.is_empty() {
        return width;
    }
    let available = width - label.chars().count() as i64;
    if available < 2 {
        label.chars().count() as i64 + 2
    } else if available % 2 == 1 {
        width - 1
    } else {
        width
    }
}
fn shape_label(
    canvas: &mut Canvas,
    x: i64,
    y: i64,
    bottom: i64,
    width: i64,
    height: i64,
    label: &str,
    position: &str,
) {
    if label.is_empty() {
        return;
    }
    let max = label
        .split('\n')
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0) as i64;
    canvas.label(
        x + (width - max) / 2,
        label_y(y, bottom, height, position),
        label,
    );
}
fn border(canvas: &mut Canvas, x: i64, y: i64, right: i64, bottom: i64, symbol: Option<char>) {
    // In Go's corner map later insertions win when dimensions collapse.
    let corners = [
        ((x, y), '┌'),
        ((right, y), '┐'),
        ((x, bottom), '└'),
        ((right, bottom), '┘'),
    ];
    for ix in x..=right {
        for iy in y..=bottom {
            if let Some((_, c)) = corners.iter().rev().find(|(p, _)| *p == (ix, iy)) {
                canvas.paint(ix, iy, *c);
            } else if iy == y && ix == x + 1 && symbol.is_some() {
                canvas.paint(ix, iy, symbol.unwrap());
            } else if ix == x || ix == right {
                canvas.paint(ix, iy, '│');
            } else if iy == y || iy == bottom {
                canvas.paint(ix, iy, '─');
            }
        }
    }
}
fn separator(canvas: &mut Canvas, x: i64, right: i64, y: i64) {
    for ix in x..=right {
        canvas.paint(
            ix,
            y,
            if ix == x {
                '├'
            } else if ix == right {
                '┤'
            } else {
                '─'
            },
        );
    }
}
fn field(canvas: &mut Canvas, x: i64, right: i64, y: i64, width: i64, name: &str, kind: &str) {
    canvas.label(x + 1, y, name);
    if !kind.is_empty() {
        let maximum = width - name.chars().count() as i64 - 4;
        let mut field_type = kind.to_owned();
        if kind.chars().count() as i64 > maximum && maximum > 3 {
            field_type = kind.chars().take(maximum as usize - 3).collect();
            field_type.push_str("...");
        }
        canvas.label(
            right - field_type.chars().count() as i64 - 1,
            y,
            &field_type,
        );
    }
}

#[derive(Clone, Copy, Default)]
struct Boundary {
    left: i64,
    top: i64,
    right: i64,
    bottom: i64,
}
impl Boundary {
    fn contains(self, x: i64, y: i64) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }
}
fn sign(v: f64) -> i64 {
    if v > 0.0 {
        1
    } else if v < 0.0 {
        -1
    } else {
        0
    }
}
fn preserve_width(shape: &Value, connections: &[Value]) -> bool {
    let (px, py, w, h) = (
        number(&shape["pos"], "x"),
        number(&shape["pos"], "y"),
        number(shape, "width"),
        number(shape, "height"),
    );
    connections.iter().any(|c| {
        let route = values(&c["route"]);
        [route.first(), route.last()]
            .into_iter()
            .flatten()
            .any(|p| {
                (number(p, "x") - (px + w)).abs() < FW / 2.0
                    && number(p, "y") >= py
                    && number(p, "y") <= py + h
            })
    })
}
fn preserve_height(shape: &Value, connections: &[Value]) -> bool {
    // A compact header occupies two row intervals: border, name, border.
    // Expanding it for centering exposes part of the lifeline in its body.
    // d2ascii.go preserveShapeHeight.
    if matches!(text(shape, "sequenceRole"), "actor" | "repeat")
        && matches!(text(shape, "type"), "rectangle" | "square")
    {
        return true;
    }
    let (px, py, w) = (
        number(&shape["pos"], "x"),
        number(&shape["pos"], "y"),
        number(shape, "width"),
    );
    connections.iter().any(|c| {
        values(&c["route"]).windows(2).any(|p| {
            (number(&p[0], "y") - number(&p[1], "y")).abs() < 0.1
                && (number(&p[0], "y") - py).abs() < FH
                && number(&p[0], "x").min(number(&p[1], "x")) <= px + w
                && number(&p[0], "x").max(number(&p[1], "x")) >= px
        })
    })
}
fn boundary(shape: &Value, connections: &[Value]) -> Boundary {
    let (mut px, py, mut width, mut height) = (
        number(&shape["pos"], "x"),
        number(&shape["pos"], "y"),
        number(shape, "width"),
        number(shape, "height"),
    );
    if shape["multiple"] == Value::Bool(true) {
        px -= 10.0;
        width += 10.0;
        height += 10.0;
    }
    let (mut x, mut y, mut w, mut h) = (
        round(px / FW),
        round(py / FH),
        round(width / FW),
        round(height / FH),
    );
    if text(shape, "sequenceRole") == "span" {
        return Boundary {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        };
    }
    let label = text(shape, "label");
    if preserve_width(shape, connections) && !label.is_empty() {
        let available = w - label.chars().count() as i64;
        if available >= 2 && available % 2 == 1 {
            width += FW.trunc();
            x = round(px / FW);
            y = round(py / FH);
            w = round(width / FW);
            h = round(height / FH);
        }
    }
    if !label.is_empty() && h % 2 == 0 && !preserve_height(shape, connections) {
        if h > 2 {
            h -= 1;
            y += 1;
        } else {
            h += 1;
        }
    }
    w = adjust_width(w, label);
    Boundary {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}
type RoutePoint = (f64, f64);
fn shift_until_empty(canvas: &Canvas, point: &mut RoutePoint, dx: f64, dy: f64) {
    while let Some(c) = canvas.get(round(point.0), round(point.1)) {
        if c == ' ' {
            break;
        }
        point.0 += dx;
        point.1 += dy;
    }
}
fn process_route(
    canvas: &Canvas,
    route: &[RoutePoint],
    from: Boundary,
    to: Boundary,
) -> Vec<RoutePoint> {
    let mut merged = Vec::new();
    if let Some(first) = route.first() {
        merged.push(*first);
    }
    if route.len() >= 2 {
        let mut last = route[0];
        let mut direction = sign(route[0].0 - route[1].0) + 2 * sign(route[0].1 - route[1].1);
        for point in &route[1..] {
            let new = sign(last.0 - point.0) + 2 * sign(last.1 - point.1);
            if direction != new {
                merged.push(last);
                direction = new;
            }
            last = *point;
        }
        if merged.last() != Some(&last) {
            merged.push(last);
        }
    }
    for point in &mut merged {
        point.0 = round(point.0 / FW) as f64;
        point.1 = round(point.1 / FH) as f64;
    }
    let mut points: Vec<RoutePoint> = Vec::new();
    for point in merged {
        if let Some(&(px, py)) = points.last() {
            if (px - point.0).abs() > 0.5 && (py - point.1).abs() > 0.5 {
                points.push((point.0, py));
            }
        }
        points.push(point);
    }
    if points.len() >= 2 {
        let (first, second) = (points[0], points[1]);
        let (dx, dy) = (second.0 - first.0, second.1 - first.1);
        if from.contains(round(first.0), round(first.1)) {
            let length = (dx * dx + dy * dy).sqrt();
            if length > 0.0 {
                while from.contains(round(points[0].0), round(points[0].1)) {
                    points[0].0 += dx / length;
                    points[0].1 += dy / length;
                }
            }
        } else if dy.abs() < 0.1 && dx != 0.0 {
            shift_until_empty(canvas, &mut points[0], sign(dx) as f64, 0.0);
        } else if dx.abs() < 0.1 && dy != 0.0 {
            shift_until_empty(canvas, &mut points[0], 0.0, sign(dy) as f64);
        }
        let last = points.len() - 1;
        let (a, b) = (points[last - 1], points[last]);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        if to.contains(round(b.0), round(b.1)) {
            let length = (dx * dx + dy * dy).sqrt();
            if length > 0.0 {
                while to.contains(round(points[last].0), round(points[last].1)) {
                    points[last].0 -= dx / length;
                    points[last].1 -= dy / length;
                }
            }
        } else if dy.abs() < 0.1 && dx != 0.0 {
            shift_until_empty(canvas, &mut points[last], -sign(dx) as f64, 0.0);
        } else if dx.abs() < 0.1 && dy != 0.0 {
            shift_until_empty(canvas, &mut points[last], 0.0, -sign(dy) as f64);
        }
    }
    points
}
fn raw_label(canvas: &mut Canvas, x: i64, y: i64, label: &str) {
    for (line_no, line) in label.split('\n').enumerate() {
        for (offset, c) in line.chars().enumerate() {
            canvas.set(x + offset as i64, y + line_no as i64, c);
        }
    }
}
fn arrow(dx: f64, dy: f64) -> Option<char> {
    match (sign(dx), sign(dy)) {
        (0, -1) => Some('▲'),
        (1, 0) => Some('▶'),
        (0, 1) => Some('▼'),
        (-1, 0) => Some('◀'),
        _ => None,
    }
}
fn draw_route(
    canvas: &mut Canvas,
    connection: &Value,
    shapes: &[Value],
    connections: &[Value],
    offset_x: f64,
    offset_y: f64,
) -> Result<(), String> {
    let original = values(&connection["route"])
        .iter()
        .map(|p| (number(p, "x") + offset_x, number(p, "y") + offset_y))
        .collect::<Vec<_>>();
    let (mut from, mut to) = (Boundary::default(), Boundary::default());
    for shape in shapes {
        if text(shape, "id") == text(connection, "src") {
            from = boundary(shape, connections);
        } else if text(shape, "id") == text(connection, "dst") {
            to = boundary(shape, connections);
        }
    }
    let route = process_route(canvas, &original, from, to);
    let mut turns = std::collections::BTreeMap::new();
    for triple in route.windows(3) {
        let (a, b, c) = (triple[0], triple[1], triple[2]);
        let key = (
            sign(b.0 - a.0),
            sign(b.1 - a.1),
            sign(c.0 - b.0),
            sign(c.1 - b.1),
        );
        let corner = match key {
            (-1, 0, 0, -1) | (0, 1, 1, 0) => Some('└'),
            (-1, 0, 0, 1) | (0, -1, 1, 0) => Some('┌'),
            (0, -1, -1, 0) | (1, 0, 0, 1) => Some('┐'),
            (0, 1, -1, 0) | (1, 0, 0, -1) => Some('┘'),
            _ => None,
        };
        if let Some(corner) = corner {
            turns.insert((round(b.0), round(b.1)), corner);
        }
    }
    let label = text(connection, "label");
    let mut label_position = None;
    if !label.trim().is_empty() {
        let (mut largest, mut old_scale) = (0.0, 0.0);
        for (index, pair) in route.windows(2).enumerate() {
            let (a, b) = (pair[0], pair[1]);
            let (dx, dy) = ((a.0 - b.0).abs(), (a.1 - b.1).abs());
            let difference = dx.max(dy);
            let scale = sign(dx).abs() as f64 * FW + sign(dy).abs() as f64 * FH;
            if difference * scale > largest * old_scale {
                largest = difference;
                let best_x = if difference == dx {
                    a.0 + sign(b.0 - a.0) as f64 * difference / 2.0
                } else {
                    a.0
                };
                let length = label
                    .split('\n')
                    .map(|line| line.chars().count())
                    .max()
                    .unwrap_or(0) as i64;
                label_position = Some((index, round(best_x) - length / 2, difference));
            }
            old_scale = scale;
        }
    }
    for (index, pair) in route.windows(2).enumerate() {
        let ((ax, ay), (cx, cy)) = (pair[0], pair[1]);
        let step = (cx - ax).abs().max((cy - ay).abs());
        if step == 0.0 {
            continue;
        }
        let (sx, sy) = ((cx - ax) / step, (cy - ay) / step);
        let (mut fx, mut fy) = (ax, ay);
        let (mut x, mut y) = (round(ax), round(ay));
        let mut attempt = 0;
        let mut label_cell = None;
        let mut arrowheads = Vec::new();
        loop {
            attempt += 1;
            if (x == round(cx) && y == round(cy)) || attempt == 200 {
                break;
            }
            x = round(fx);
            y = round(fy);
            if !canvas.inside(x, y)
                || canvas
                    .get(x, y)
                    .is_some_and(d2_rs_language::parser::is_go_letter_or_digit)
            {
                fx += sx;
                fy += sy;
                continue;
            }
            if let Some(corner) = turns.get(&(x, y)) {
                canvas.paint(x, y, *corner);
            } else if index + 1 == original.len().saturating_sub(1)
                && x == round(cx)
                && y == round(cy)
                && text(connection, "dstArrow") != "none"
            {
                if let Some(glyph) = arrow(sx, sy) {
                    let boundary_char = canvas.get(x, y).is_some_and(|c| {
                        ['─', '│', '┌', '┐', '└', '┘', '╭', '╮', '╰', '╯']
                            .into_iter()
                            .any(|g| canvas.chars.glyph(g) == c)
                    });
                    let (arrow_x, arrow_y) = (x - round(sx), y - round(sy));
                    if boundary_char && canvas.inside(arrow_x, arrow_y) {
                        canvas.paint(arrow_x, arrow_y, glyph);
                        if label_position.is_some() {
                            arrowheads.push((arrow_x, arrow_y));
                        }
                    } else {
                        canvas.paint(x, y, glyph);
                        if label_position.is_some() {
                            arrowheads.push((x, y));
                        }
                    }
                }
                if !connection["dstLabel"].is_null() {
                    let value = text(&connection["dstLabel"], "label");
                    let length = value
                        .split('\n')
                        .map(|line| line.chars().count())
                        .max()
                        .unwrap_or(0) as i64;
                    let (lx, ly) = if sx.abs() > 0.0 {
                        (
                            if sx > 0.0 {
                                cx as i64 - 1 - length
                            } else {
                                cx as i64
                            },
                            (cy - 1.0) as i64,
                        )
                    } else if sy.abs() > 0.0 {
                        ((cx + 1.0) as i64, (cy - 1.0) as i64)
                    } else {
                        (0, 0)
                    };
                    raw_label(canvas, lx + 2, ly, value);
                }
            } else if index == 0
                && x == round(ax)
                && y == round(ay)
                && text(connection, "srcArrow") != "none"
            {
                if let Some(glyph) = arrow(-sx, -sy) {
                    canvas.paint(x, y, glyph);
                }
                if label_position.is_some() {
                    arrowheads.push((x, y));
                }
                if !connection["srcLabel"].is_null() {
                    let value = text(&connection["srcLabel"], "label");
                    let length = value
                        .split('\n')
                        .map(|line| line.chars().count())
                        .max()
                        .unwrap_or(0) as i64;
                    let (lx, ly) = if sx.abs() > 0.0 {
                        (
                            if sx > 0.0 {
                                ax as i64
                            } else {
                                ax as i64 - 1 - length
                            },
                            (cy - 1.0) as i64,
                        )
                    } else if sy.abs() > 0.0 {
                        ((cx + 1.0) as i64, (cy - 1.0) as i64)
                    } else {
                        (0, 0)
                    };
                    raw_label(canvas, lx, ly, value);
                }
            } else {
                let existing = canvas.get(x, y).unwrap_or(' ');
                let overwrite = existing != ' ';
                if sx == 0.0 {
                    let junction = [from, to].into_iter().any(|b| {
                        (y == b.top || y == b.bottom) && existing == canvas.chars.glyph('─')
                    });
                    let skip = (existing == '_' && (y == from.bottom || y == to.bottom))
                        || (existing == canvas.chars.glyph('‾') && (y == from.top || y == to.top));
                    if overwrite && junction {
                        canvas.paint(x, y, if sy > 0.0 { '┬' } else { '┴' });
                    } else if !(overwrite && skip) {
                        canvas.paint(x, y, '│');
                    }
                } else {
                    let junction = [from, to].into_iter().any(|b| {
                        (x == b.right - 1 || x == b.left - 1) && existing == canvas.chars.glyph('│')
                    });
                    canvas.paint(
                        x,
                        y,
                        if overwrite && junction {
                            if sx > 0.0 { '├' } else { '┤' }
                        } else {
                            '─'
                        },
                    );
                }
            }
            if let Some((segment, _, difference)) = label_position {
                let middle = if sy != 0.0 {
                    round(ay) + round(difference / 2.0) * sign(sy) == y
                } else if sx != 0.0 {
                    round(ax) + round(difference / 2.0) * sign(sx) == x
                } else {
                    false
                };
                if segment == index && middle {
                    label_cell = Some((x, y));
                }
            }
            fx += sx;
            fy += sy;
        }
        if let (Some((x, y)), Some((segment, label_x, _))) = (label_cell, label_position) {
            if sy != 0.0 {
                canvas.set(x, y, ' ');
                raw_label(canvas, label_x, y, label);
            } else if sx != 0.0 {
                let position = text(connection, "labelPosition");
                let y_factor = if position.contains("TOP") {
                    -1
                } else if position.contains("BOTTOM") {
                    1
                } else {
                    0
                };
                let mut x_pos = label_x;
                if position.contains("LEFT") {
                    let point = original
                        .get(segment + ((sign(sx) - 1) / 2).unsigned_abs() as usize)
                        .ok_or("source ASCII route label index out of range")?;
                    x_pos = point.0 as i64;
                } else if position.contains("RIGHT") {
                    let point = original
                        .get(segment + ((sign(sx) + 1) / 2) as usize)
                        .ok_or("source ASCII route label index out of range")?;
                    x_pos = point.0 as i64
                        - label
                            .split('\n')
                            .map(|line| line.chars().count())
                            .max()
                            .unwrap_or(0) as i64
                            / 2;
                }
                let label_y = y + y_factor;
                let lines: Vec<_> = label.split('\n').collect();
                let covers_arrow = arrowheads.iter().any(|&(arrow_x, arrow_y)| {
                    let row = arrow_y - label_y;
                    row >= 0
                        && (row as usize) < lines.len()
                        && arrow_x >= x_pos
                        && arrow_x - x_pos < lines[row as usize].chars().count() as i64
                });
                if covers_arrow {
                    canvas.label_above(x_pos, y, label);
                } else {
                    raw_label(canvas, x_pos, label_y, label);
                }
            }
        }
    }
    Ok(())
}

fn draw_shape(
    canvas: &mut Canvas,
    shape: &Value,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    preserve_height: bool,
) -> Result<(), String> {
    let kind = text(shape, "type");
    let label = text(shape, "label");
    let position = text(shape, "labelPosition");
    let (x, mut y, mut w, mut h) = (
        round(x / FW),
        round(y / FH),
        round(width / FW),
        round(height / FH),
    );
    let rectangle = !matches!(
        kind,
        "page"
            | "hexagon"
            | "person"
            | "stored_data"
            | "cylinder"
            | "package"
            | "parallelogram"
            | "queue"
            | "step"
            | "callout"
            | "document"
            | "diamond"
            | "class"
            | "sql_table"
    );
    if rectangle || kind == "page" {
        if !label.is_empty() && h % 2 == 0 && !(rectangle && preserve_height) {
            if h > 2 {
                h -= 1;
                y += 1;
            } else {
                h += 1;
            }
        }
        w = adjust_width(w, label);
    }
    if kind == "cylinder" {
        w = adjust_width(w, label);
    }
    if kind == "stored_data" {
        if h < 5 {
            h = 5;
        } else if h % 2 == 0 {
            h += 1;
        }
    }
    if kind == "step" && h % 2 == 1 {
        h += 1;
    }
    if kind == "diamond" {
        if w % 2 == 0 {
            w += 1;
        }
        if h % 2 == 0 {
            h += 1;
        }
    }
    let (right, bottom) = if rectangle || matches!(kind, "class" | "sql_table") {
        (x + w, y + h)
    } else {
        (x + w - 1, y + h - 1)
    };
    if rectangle {
        let symbol = match kind {
            "cloud" => Some('☁'),
            "circle" => Some('●'),
            "oval" => Some('⬭'),
            _ => None,
        };
        border(canvas, x, y, right, bottom, symbol);
    } else if matches!(kind, "class" | "sql_table") {
        border(canvas, x, y, right, bottom, None);
        let fields = values(&shape["fields"]);
        let methods = values(&shape["methods"]);
        let columns = values(&shape["columns"]);
        if (kind == "class" && fields.is_empty() && methods.is_empty())
            || (kind == "sql_table" && columns.is_empty())
        {
            shape_label(canvas, x, y, bottom, w, h, label, position);
            return Ok(());
        }
        let mut current = y + 1;
        if !label.is_empty() {
            for iy in current..=current + 1 {
                for ix in x + 1..right {
                    canvas.set(ix, iy, ' ');
                }
            }
            canvas.label(x + (w - label.chars().count() as i64) / 2, current, label);
            separator(canvas, x, right, current + 2);
            current += 3;
        }
        if kind == "class" {
            for (members, method) in [(fields, false), (methods, true)] {
                for member in members {
                    if current >= bottom {
                        break;
                    }
                    let prefix = match text(member, "visibility") {
                        "protected" => "#",
                        "private" => "-",
                        _ => "+",
                    };
                    let name = format!("{prefix}{}", text(member, "name"));
                    field(
                        canvas,
                        x,
                        right,
                        current,
                        w,
                        &name,
                        text(member, if method { "return" } else { "type" }),
                    );
                    current += 1;
                }
                if !method && !fields.is_empty() && !methods.is_empty() && current < bottom {
                    separator(canvas, x, right, current);
                    current += 1;
                }
            }
        } else {
            let primary_key: Vec<i64> = values(&shape["primaryKey"])
                .iter()
                .filter_map(|value| value.as_i64())
                .collect();
            let mut key_ordinals = std::collections::HashMap::new();
            let mut badge_width = 0i64;
            if !primary_key.is_empty() {
                // There is no row divider or shared cell in a text table.
                for (index, row) in primary_key.iter().enumerate() {
                    key_ordinals.insert(*row, index as i64 + 1);
                }
                badge_width = 2 + primary_key.len().to_string().len() as i64 + 1;
                for column in columns {
                    let name = text(&column["name"], "label").chars().count() as i64;
                    let kind = text(&column["type"], "label").chars().count() as i64;
                    if w - badge_width < name + kind + 3 {
                        badge_width = 0;
                        break;
                    }
                }
            }
            for (index, column) in columns.iter().enumerate() {
                if current >= bottom {
                    break;
                }
                let mut field_right = right;
                let mut field_width = w;
                if let Some(&ordinal) = key_ordinals.get(&(index as i64))
                    && ordinal != 0
                    && badge_width > 0
                {
                    let badge = format!("PK{ordinal}");
                    canvas.label(right - badge.chars().count() as i64 - 1, current, &badge);
                    field_right -= badge_width;
                    field_width -= badge_width;
                }
                field(
                    canvas,
                    x,
                    field_right,
                    current,
                    field_width,
                    text(&column["name"], "label"),
                    text(&column["type"], "label"),
                );
                current += 1;
            }
        }
        return Ok(());
    } else if kind == "page" {
        border(canvas, x, y, right, bottom, None);
        canvas.set(right, y, ' ');
        canvas.paint(right - 1, y, '┐');
        canvas.paint(right - 1, y + 1, '╲');
        canvas.paint(right, y + 1, '┐');
    } else if kind == "diamond" {
        for ix in x..=right {
            for iy in y..=bottom {
                if (iy == y || iy == bottom) && ix - x == w / 2 {
                    canvas.paint(ix, iy, '`');
                } else if (ix == x || ix == right) && iy - y == h / 2 {
                    canvas.paint(ix, iy, '-');
                }
            }
        }
        let route = [
            (x, y + h / 2),
            (x + w / 2, y),
            (right, y + h / 2),
            (x + w / 2, bottom),
            (x, y + h / 2),
        ];
        for points in route.windows(2) {
            let ((ax, ay), (bx, by)) = (points[0], points[1]);
            let steps = (bx - ax).abs().max((by - ay).abs());
            let (mut fx, mut fy) = (ax as f64, ay as f64);
            for _ in 0..steps {
                fx += (bx - ax) as f64 / steps as f64;
                fy += (by - ay) as f64 / steps as f64;
                canvas.paint(round(fx), round(fy), '*');
            }
        }
    } else {
        let document_curves = if kind == "document" {
            let n = (w - 2) / 2;
            if n < 0 {
                return Err("negative ASCII document curve length".into());
            }
            let curve = (n / 2).min(3) + 1;
            let mut left = Vec::new();
            let mut right = Vec::new();
            for i in 0..n {
                let index = if i < curve {
                    i
                } else if (i - n + 1).abs() < curve {
                    (i - n + 1).abs()
                } else {
                    3
                } as usize;
                left.push(b"`-._"[index] as char);
                right.push(".-`‾".as_bytes()[index] as char);
            }
            Some((n, left, right))
        } else {
            None
        };
        for ix in x..=right {
            for iy in y..=bottom {
                let (rx, ry) = (ix - x, iy - y);
                let mut c = None;
                match kind {
                    "hexagon" => {
                        let offset = (h as f64 / 2.0).ceil() as i64;
                        if iy == y && ix >= x + offset && ix <= right - offset {
                            c = Some('‾');
                        } else if iy == bottom && ix >= x + offset && ix <= right - offset {
                            c = Some('_');
                        } else if offset % 2 == 1
                            && (ix == x || ix == right)
                            && iy == y + offset - 1
                        {
                            c = Some('╳');
                        } else if ry + rx + 1 == offset
                            || (bottom - iy) + (right - ix) + 1 == offset
                        {
                            c = Some('╱');
                        } else if ry + (right - ix) + 1 == offset
                            || (bottom - iy) + rx + 1 == offset
                        {
                            c = Some('╲');
                        }
                    }
                    "parallelogram" => {
                        if rx + ry == h - 1 || rx + ry == w - 1 {
                            c = Some('╱');
                        } else if iy == y && ix >= x + h && ix < right {
                            c = Some('‾');
                        } else if iy == bottom && ix > x && ix <= right - h {
                            c = Some('_');
                        }
                    }
                    "package" => {
                        let corners = [
                            ((x, y), '┌'),
                            ((x + w / 2, y), '┐'),
                            ((right, y + 1), '┐'),
                            ((x + w / 2, y + 1), '└'),
                            ((x, bottom), '└'),
                            ((right, bottom), '┘'),
                        ];
                        if let Some((_, v)) = corners.iter().rev().find(|(p, _)| *p == (ix, iy)) {
                            c = Some(*v);
                        } else if (iy == y && ix > x && ix < x + w / 2)
                            || (iy == bottom && ix > x && ix < right)
                            || (iy == y + 1 && ix > x + w / 2 && ix < right)
                        {
                            c = Some('─');
                        } else if (ix == x && iy > y && iy < bottom)
                            || (ix == right && iy > y + 1 && iy < bottom)
                        {
                            c = Some('│');
                        }
                    }
                    "cylinder" => {
                        if iy != y && iy != bottom && (ix == x || ix == right) {
                            c = Some('│');
                        } else if iy == y {
                            if ix == x + 1 || ix == right - 1 {
                                c = Some('.');
                            } else if ix == x + 2 || ix == right - 2 {
                                c = Some('-');
                            } else if ix > x + 2 && ix < right - 2 {
                                c = Some('‾');
                            }
                        } else if iy == bottom || iy == y + 1 {
                            if ix == x + 1 {
                                c = Some('╲');
                            } else if ix == right - 1 {
                                c = Some('╱');
                            } else if ix == x + 2 || ix == right - 2 {
                                c = Some('-');
                            } else if ix > x + 2 && ix < right - 2 {
                                c = Some('_');
                            }
                        }
                    }
                    "queue" => {
                        if (iy == y && (ix == x + 1 || ix == right - 2))
                            || (iy == bottom && ix == right - 1)
                        {
                            c = Some('╱');
                        } else if (iy == y && ix == right - 1)
                            || (iy == bottom && (ix == x + 1 || ix == right - 2))
                        {
                            c = Some('╲');
                        } else if (ix == x || ix == right || ix == right - 3)
                            && iy > y
                            && iy < bottom
                        {
                            c = Some('│');
                        } else if iy == y && ix > x + 1 && ix < right - 1 {
                            c = Some('‾');
                        } else if iy == bottom && ix > x + 1 && ix < right - 3 {
                            c = Some('_');
                        }
                    }
                    "step" => {
                        if (ix < x + h / 2 && rx - ry == 0)
                            || (ix > right - h / 2 && (rx - ry).abs() == w - h / 2)
                        {
                            c = Some('╲');
                        } else if (ix < x + h / 2 && rx + ry == h - 1)
                            || (ix > right - h / 2 && rx + ry == w - 1 + h / 2)
                        {
                            c = Some('╱');
                        } else if iy == y && ix > x && ix < right - h / 2 {
                            c = Some('‾');
                        } else if iy == bottom && ix > x && ix < right - h / 2 {
                            c = Some('_');
                        }
                    }
                    "callout" => {
                        let tail = h / 2;
                        let corners = [
                            ((x, y), '┌'),
                            ((right, y), '┐'),
                            ((x, bottom - tail), '└'),
                            ((right, bottom - tail), '┘'),
                        ];
                        if let Some((_, v)) = corners.iter().rev().find(|(p, _)| *p == (ix, iy)) {
                            c = Some(*v);
                        } else if (iy == y || iy == bottom - tail) && ix > x && ix < right {
                            c = Some('─');
                        } else if (ix == x || ix == right) && iy > y && iy < bottom - tail {
                            c = Some('│');
                        } else if ix == right - (tail + 2) && iy > bottom - tail {
                            c = Some('│');
                        } else if iy > bottom - tail && rx + ry == w {
                            c = Some('╱');
                        }
                    }
                    "stored_data" => {
                        let offset = (h + 1) / 2;
                        if iy == y + offset - 1 && ix == x {
                            c = Some('│');
                        } else if ix < x + offset {
                            if iy < y + offset && rx + ry == offset - 1 {
                                c = Some('╱');
                            } else if iy >= y + offset && (rx - ry).abs() == offset - 1 {
                                c = Some('╲');
                            }
                        } else if iy == y && ix < right {
                            c = Some('‾');
                        } else if iy == bottom && ix < right {
                            c = Some('_');
                        } else if ix > right - offset {
                            if iy == y + offset - 1 && ix == right - (offset - 1) {
                                c = Some('│');
                            } else if rx + ry == w - 1 {
                                c = Some('╱');
                            } else if (rx - ry).abs() == (w - h).abs() {
                                c = Some('╲');
                            }
                        }
                    }
                    "person" => {
                        let body = h - 2;
                        let hw = if w % 2 == 1 { 3 } else { 2 };
                        let offset = (w - hw) / 2;
                        if iy == bottom {
                            c = Some('‾');
                        } else if iy >= y + 2 && iy < bottom {
                            if rx + ry == body {
                                c = Some('╱');
                            } else if rx - (ry - 2) - 1 == (w - (h - 2)).abs() {
                                c = Some('╲');
                            } else if iy == y + 2 && ix >= x + body - 1 && ix <= right - (body - 1)
                            {
                                c = Some('‾');
                            }
                        } else if iy < y + 2 {
                            if iy == y && ix >= x + offset && ix <= right - offset {
                                c = Some('‾');
                            }
                            if iy == y + 1 && ix >= x + offset && ix <= right - offset {
                                c = Some('_');
                            }
                            if (iy == y && ix == x + offset - 1)
                                || (iy == y + 1 && ix == right - offset + 1)
                            {
                                c = Some('╱');
                            }
                            if (iy == y + 1 && ix == x + offset - 1)
                                || (iy == y && ix == right - offset + 1)
                            {
                                c = Some('╲');
                            }
                        }
                    }
                    "document" => {
                        let (n, left, right_curve) = document_curves.as_ref().unwrap();
                        if (ix == x || ix == right) && iy == y {
                            c = Some(if ix == right { '┐' } else { '┌' });
                        } else if iy == y && ix > x && ix < right {
                            c = Some('─');
                        } else if (ix == x || ix == right) && iy > y && iy < bottom {
                            c = Some('│');
                        } else if iy == bottom
                            && ix > x
                            && rx <= *n
                            && rx > 0
                            && (rx - 1) < left.len() as i64
                        {
                            c = Some(left[(rx - 1) as usize]);
                        } else if iy == bottom - 1
                            && rx > *n
                            && ix < right
                            && rx - w / 2 < right_curve.len() as i64
                        {
                            c = right_curve.get((rx - w / 2) as usize).copied();
                        }
                    }
                    _ => unreachable!(),
                }
                if let Some(c) = c {
                    if kind == "document" && matches!(c, 'â' | '`') {
                        canvas.set(ix, iy, c);
                    } else {
                        canvas.paint(ix, iy, c);
                    }
                }
            }
        }
    }
    if kind == "cylinder" {
        if !label.is_empty() {
            canvas.label(
                x + (w - label.chars().count() as i64) / 2,
                label_y(y + 1, bottom, h, position),
                label,
            );
        }
    } else if matches!(kind, "diamond" | "step" | "callout" | "document") {
        if !label.is_empty() {
            let height = match kind {
                "callout" => (h + 1) / 2,
                "document" => h - 2,
                _ => h,
            };
            canvas.label(
                x + (w - label.chars().count() as i64) / 2,
                label_y(y, bottom, height, position),
                label,
            );
        }
    } else {
        shape_label(canvas, x, y, bottom, w, h, label, position);
    }
    Ok(())
}

/// Render a decoded public target using source ASCII artist semantics.
/// The source RenderOpts.Scale is unused; its artist retains SCALE=1.
pub fn render(diagram: &TargetDiagram, mode: &str, scale: Option<f64>) -> Result<String, String> {
    render_with_nested_bounds(diagram, mode, scale, None)
}

/// Render a text preview with a cell budget for the canvas and its inserted label rows.
/// A zero budget uses the same limits as [`render`].
pub fn render_with_cell_limit(
    diagram: &TargetDiagram,
    mode: &str,
    max_cells: usize,
) -> Result<String, String> {
    render_target(diagram, mode, None, max_cells)
}

/// [`render`] with the bounding box of descendant boards that the target
/// diagram does not carry; it joins Diagram.NestedBoundingBox.
pub fn render_with_nested_bounds(
    diagram: &TargetDiagram,
    mode: &str,
    _scale: Option<f64>,
    descendant_bounds: Option<[f64; 4]>,
) -> Result<String, String> {
    render_target(diagram, mode, descendant_bounds, 0)
}

fn clear_label(value: &Value) -> Value {
    let mut drawn = value.clone();
    if let Some(obj) = drawn.as_object_mut() {
        obj.insert("label".to_owned(), Value::String(String::new()));
    }
    drawn
}
fn numbered_caption(number: i64, label: &str) -> String {
    // d2target.NumberedCaption.
    if number <= 0 {
        return label.to_owned();
    }
    if label.is_empty() {
        return number.to_string();
    }
    format!("{number}. {label}")
}
fn sequence_font_visible(kind: &str, color: &str, stroke: &str) -> bool {
    // d2target.Shape.GetFontColor / Connection.GetFontColor, then
    // color.PaintVisibleThroughout.
    let resolved = if kind == "class" || kind == "sql-table" {
        if d2_rs_render::color::is_theme_color(color) {
            stroke
        } else {
            color
        }
    } else if !color.is_empty() {
        color
    } else {
        "N1"
    };
    d2_rs_render::connection::paint_visible(resolved)
}
fn sequence_caption_cell(
    label: &str,
    label_width: f64,
    label_height: f64,
    at: (f64, f64),
    offset_x: f64,
    offset_y: f64,
) -> (i64, i64) {
    let x = round((at.0 + offset_x + label_width / 2.0) / FW);
    let y = round((at.1 + offset_y + label_height / 2.0) / FH);
    let lines: Vec<&str> = label.split('\n').collect();
    let width = lines
        .iter()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0) as i64;
    (x - width / 2, y - lines.len() as i64 / 2)
}
fn sequence_caption_collides(canvas: &Canvas, x: i64, y: i64, label: &str, outside: bool) -> bool {
    let vertical = canvas.chars.glyph('│');
    let arrows = [
        canvas.chars.glyph('◀'),
        canvas.chars.glyph('▶'),
        canvas.chars.glyph('▲'),
        canvas.chars.glyph('▼'),
    ];
    for (i, line) in label.split('\n').enumerate() {
        for (j, _) in line.chars().enumerate() {
            let Some(cell) = canvas.get(x + j as i64, y + i as i64) else {
                continue;
            };
            if outside && cell != ' ' && cell != vertical {
                return true;
            }
            if arrows.contains(&cell) {
                return true;
            }
        }
    }
    false
}
fn draw_sequence_guides(canvas: &mut Canvas, connections: &[Value], offset_x: f64, offset_y: f64) {
    // Lifelines are behind frame borders, actors and activations.
    for connection in connections {
        if text(connection, "sequenceRole") != "lifeline" || number(connection, "opacity") <= 0.0 {
            continue;
        }
        let route = values(&connection["route"]);
        if route.len() != 2 {
            continue;
        }
        let x = round((number(&route[0], "x") + offset_x) / FW);
        let start = round((number(&route[0], "y") + offset_y) / FH);
        let end = round((number(&route[1], "y") + offset_y) / FH);
        let vertical = canvas.chars.glyph('│');
        if start <= end {
            for y in start..=end {
                canvas.set(x, y, vertical);
            }
        }
    }
    for connection in connections {
        if text(connection, "sequenceRole") != "divider" || number(connection, "opacity") <= 0.0 {
            continue;
        }
        let route = values(&connection["route"]);
        if route.len() != 2 {
            continue;
        }
        let left = round((number(&route[0], "x") + offset_x) / FW);
        let y = round((number(&route[0], "y") + offset_y) / FH);
        let right = round((number(&route[1], "x") + offset_x) / FW);
        let mut x = left + 1;
        while x < right {
            canvas.set(x, y, '-');
            x += 2;
        }
    }
}
fn draw_sequence_span(canvas: &mut Canvas, x: f64, y: f64, w: f64, h: f64) {
    let x = round(x / FW);
    let y = round(y / FH);
    let w = round(w / FW);
    let h = round(h / FH);
    let mut row = (y + 1).max(0);
    let row_end = canvas.height().min(y + h);
    while row < row_end {
        let mut col = (x + 1).max(0);
        let col_end = canvas.width().min(x + w);
        while col < col_end {
            canvas.set(col, row, ' ');
            col += 1;
        }
        row += 1;
    }
    border(canvas, x, y, x + w, y + h, None);
}
fn draw_sequence_captions(
    canvas: &mut Canvas,
    diagram: &TargetDiagram,
    shapes: &[Value],
    connections: &[Value],
    offset_x: f64,
    offset_y: f64,
) {
    for (index, shape) in shapes.iter().enumerate() {
        let role = text(shape, "sequenceRole");
        if !matches!(role, "branch" | "group" | "span")
            || number(shape, "opacity") <= 0.0
            || text(shape, "label").is_empty()
            || !sequence_font_visible(
                text(shape, "type"),
                text(shape, "color"),
                text(shape, "stroke"),
            )
        {
            continue;
        }
        let Some(at) = diagram.shape_label_top_left(index) else {
            continue;
        };
        let label = text(shape, "label");
        let (mut x, mut y) = sequence_caption_cell(
            label,
            number(shape, "labelWidth"),
            number(shape, "labelHeight"),
            at,
            offset_x,
            offset_y,
        );
        let position = text(shape, "labelPosition");
        if position.starts_with("INSIDE_TOP_") {
            let border = round((number(&shape["pos"], "y") + offset_y) / FH);
            y = y.max(border + 1);
        }
        if position.ends_with("_LEFT") {
            x = ((at.0 + offset_x) / FW).ceil() as i64;
        }
        if role == "span" && !position.starts_with("OUTSIDE_") {
            let left = round((number(&shape["pos"], "x") + offset_x) / FW);
            let span_width = round(number(shape, "width") / FW);
            let caption_width = label
                .split('\n')
                .map(|line| line.chars().count())
                .max()
                .unwrap_or(0) as i64;
            if caption_width >= span_width {
                x = left + span_width + 1;
            } else {
                x = (left + 1).max(x.min(left + span_width - caption_width));
            }
        }
        canvas.label(x, y, label);
    }
    for (index, connection) in connections.iter().enumerate() {
        let ordinal = integer(connection, "sequenceNumber");
        let label = numbered_caption(ordinal, text(connection, "label"));
        if text(connection, "sequenceRole") != "message"
            || number(connection, "opacity") == 0.0
            || label.is_empty()
            || !sequence_font_visible("", text(connection, "color"), "")
            || values(&connection["route"]).len() < 2
        {
            continue;
        }
        let Some(at) = diagram.connection_label_top_left(index) else {
            continue;
        };
        let (x, mut y) = sequence_caption_cell(
            &label,
            number(connection, "labelWidth"),
            number(connection, "labelHeight"),
            at,
            offset_x,
            offset_y,
        );
        let route = values(&connection["route"]);
        let first = number(&route[0], "y");
        let last = number(&route[route.len() - 1], "y");
        let wire_top = first.min(last);
        let wire_bottom = first.max(last);
        let top = round((wire_top + offset_y) / FH);
        let bottom = round((wire_bottom + offset_y) / FH);
        let above = at.1 + number(connection, "labelHeight") <= wire_top;
        let below = at.1 >= wire_bottom;
        let mut insert_at = y;
        if above {
            y = y.min(top - label.matches('\n').count() as i64 - 1);
            insert_at = top;
        } else if below {
            y = y.max(bottom + 1);
            insert_at = bottom + 1;
        }
        if sequence_caption_collides(canvas, x, y, &label, above || below) {
            canvas.label_above(x, insert_at, &label);
        } else {
            canvas.label(x, y, &label);
        }
    }
}
fn render_target(
    diagram: &TargetDiagram,
    mode: &str,
    descendant_bounds: Option<[f64; 4]>,
    max_cells: usize,
) -> Result<String, String> {
    let data = serde_json::to_value(diagram).map_err(|e| e.to_string())?;
    let shapes = values(&data["shapes"]);
    let connections = values(&data["connections"]);
    let mut bounds = diagram.nested_bounding_box()?;
    if let Some(other) = descendant_bounds {
        bounds[0] = bounds[0].min(other[0]);
        bounds[1] = bounds[1].min(other[1]);
        bounds[2] = bounds[2].max(other[2]);
        bounds[3] = bounds[3].max(other[3]);
    }
    for connection in connections {
        let route = values(&connection["route"]);
        let label = text(connection, "label");
        let mut include = |left: f64, top: f64, right: f64, bottom: f64| {
            bounds[0] = bounds[0].min(left.trunc());
            bounds[1] = bounds[1].min(top.trunc());
            bounds[2] = bounds[2].max(right.trunc());
            bounds[3] = bounds[3].max(bottom.trunc());
        };
        if !label.is_empty() && route.len() > 1 {
            let (mut largest, mut best_x) = (0.0, 0.0);
            for points in route.windows(2) {
                let dx = (number(&points[0], "x") - number(&points[1], "x")).abs();
                let dy = (number(&points[0], "y") - number(&points[1], "y")).abs();
                let diff = dx.max(dy);
                if diff > largest {
                    largest = diff;
                    best_x = number(&points[0], "x");
                    if diff == dx {
                        best_x += (number(&points[1], "x") - number(&points[0], "x")).signum()
                            * diff
                            / 2.0;
                    }
                }
            }
            let mid_y = (number(&route[0], "y") + number(route.last().unwrap(), "y")) / 2.0;
            include(
                best_x - label.chars().count() as f64 / 2.0 * FW,
                mid_y - FH,
                best_x + label.chars().count() as f64 / 2.0 * FW,
                mid_y + FH,
            );
        }
        for (key, point) in [("srcLabel", route.first()), ("dstLabel", route.last())] {
            if !connection[key].is_null() {
                if let Some(point) = point {
                    let x = number(point, "x");
                    let y = number(point, "y");
                    let length = text(&connection[key], "label").chars().count() as f64 * FW;
                    include(x - length, y - FH, x + length, y + FH);
                }
            }
        }
    }
    let offset_x = (-bounds[0]).max(0.0);
    let offset_y = (-bounds[1]).max(0.0);
    let padding = shapes
        .iter()
        .map(|s| text(s, "label").chars().count())
        .max()
        .unwrap_or(0) as i64
        + 2;
    let mut canvas = Canvas::new(
        round((bounds[2] - bounds[0]).ceil() / FW).saturating_add(padding + 1),
        round((bounds[3] - bounds[1]).ceil() / FH).saturating_add(padding + 1),
        Chars {
            standard: mode == "standard",
        },
        max_cells,
    )?;
    let mut sequence_order: Vec<&Value> = shapes
        .iter()
        .filter(|shape| !text(shape, "sequenceRole").is_empty())
        .collect();
    sequence_order.sort_by(|a, b| {
        integer(a, "zIndex")
            .cmp(&integer(b, "zIndex"))
            .then(integer(a, "level").cmp(&integer(b, "level")))
    });
    let mut sequence_order = sequence_order.into_iter();
    draw_sequence_guides(&mut canvas, connections, offset_x, offset_y);
    for shape in shapes {
        let shape = if text(shape, "sequenceRole").is_empty() {
            shape
        } else {
            sequence_order.next().expect("sequence shape")
        };
        if text(shape, "sequenceRole") == "branch"
            || (!text(shape, "sequenceRole").is_empty() && number(shape, "opacity") == 0.0)
        {
            continue;
        }
        let cleared;
        let shape = if text(shape, "sequenceRole") == "group" {
            cleared = clear_label(shape);
            &cleared
        } else {
            shape
        };
        let (px, py, w, h) = (
            number(&shape["pos"], "x"),
            number(&shape["pos"], "y"),
            number(shape, "width"),
            number(shape, "height"),
        );
        if text(shape, "sequenceRole") == "span" {
            draw_sequence_span(&mut canvas, px + offset_x, py + offset_y, w, h);
            continue;
        }
        let keep_width = preserve_width(shape, connections);
        let keep_height = preserve_height(shape, connections);
        let mut width = w;
        let label = text(shape, "label");
        let available = round(w / FW) - label.chars().count() as i64;
        if keep_width && !label.is_empty() && available >= 2 && available % 2 == 1 {
            width += FW.trunc();
        }
        let multiple = shape["multiple"] == Value::Bool(true);
        let multiple_offset = if multiple { 10.0 } else { 0.0 };
        draw_shape(
            &mut canvas,
            shape,
            px + offset_x - multiple_offset,
            py + offset_y,
            width + multiple_offset,
            h + multiple_offset,
            keep_height,
        )?;
    }
    for with_arrows in [false, true] {
        for connection in connections {
            let role = text(connection, "sequenceRole");
            let arrows =
                text(connection, "srcArrow") != "none" || text(connection, "dstArrow") != "none";
            if arrows != with_arrows
                || role == "lifeline"
                || role == "divider"
                || (!role.is_empty() && number(connection, "opacity") == 0.0)
            {
                continue;
            }
            if role == "message" {
                let drawn = clear_label(connection);
                draw_route(&mut canvas, &drawn, shapes, connections, offset_x, offset_y)?;
            } else {
                draw_route(
                    &mut canvas,
                    connection,
                    shapes,
                    connections,
                    offset_x,
                    offset_y,
                )?;
            }
        }
    }
    draw_sequence_captions(
        &mut canvas,
        diagram,
        shapes,
        connections,
        offset_x,
        offset_y,
    );
    canvas.finish(max_cells)
}

#[cfg(test)]
mod source_contract {
    use super::*;

    fn canvas(standard: bool) -> Canvas {
        Canvas::new(50, 20, Chars { standard }, 0).unwrap()
    }

    #[test]
    fn cell_budget_includes_inserted_connection_label_rows() {
        let chars = Chars { standard: false };
        assert_eq!(
            Canvas::new(4, 2, chars, 7).err().unwrap(),
            "text canvas exceeds limit of 7 cells"
        );
        let mut canvas = Canvas::new(4, 2, chars, 8).unwrap();
        canvas.label_above(0, 0, "a\n\nb");
        canvas.label_above(0, 1, "c\n");
        canvas.label_above(0, -1, "outside");
        canvas.label_above(0, 2, "outside");
        assert_eq!(
            canvas.finish(27).unwrap_err(),
            "text canvas exceeds limit of 27 cells"
        );
        assert_eq!(canvas.finish(28).unwrap(), canvas.finish(0).unwrap());
    }

    fn connection(start: (i64, i64), end: (i64, i64), label: &str) -> Value {
        serde_json::json!({
            "src": "a", "dst": "b", "srcArrow": "none", "dstArrow": "triangle",
            "label": label,
            "route": [
                {"x": start.0 as f64 * FW, "y": start.1 as f64 * FH},
                {"x": end.0 as f64 * FW, "y": end.1 as f64 * FH}
            ]
        })
    }

    // 4307b0d11: vietnamese-labels; all text occupies one column per rune.
    #[test]
    fn unicode_shape_labels_use_rune_widths() {
        for mode in ["standard", "extended"] {
            let target: TargetDiagram = serde_json::from_value(serde_json::json!({
                "shapes": [{"id": "a", "type": "rectangle", "label": "Người dùng",
                    "labelPosition": "INSIDE_MIDDLE_CENTER", "pos": {"x": 0, "y": 0},
                    "width": 195, "height": 90}]
            }))
            .unwrap();
            let output = render(&target, mode, None).unwrap();
            let line = output
                .lines()
                .find(|line| line.contains("Người dùng"))
                .unwrap();
            assert_eq!(
                line.chars().skip(1).take(19).collect::<String>(),
                "    Người dùng     "
            );
            assert_eq!(line.chars().count(), 21);
        }
    }

    #[test]
    fn unicode_field_types_truncate_at_rune_boundaries() {
        let mut canvas = canvas(false);
        field(&mut canvas, 0, 14, 2, 14, "名", "Đăngnhậpcơsở");
        // Maximum type width = 14 - 1 - 4 = 9; retain six runes and ellipsis.
        assert_eq!(canvas.rows[2][1], '名');
        assert_eq!(
            canvas.rows[2][4..13].iter().collect::<String>(),
            "Đăngnh..."
        );
    }

    // 1678ae3a2: vietnamese-horizontal-edge-label, including the old ASCII case.
    #[test]
    fn connection_labels_keep_spaces_after_segment_drawing() {
        for standard in [false, true] {
            for label in ["sang Mỹ", "hello world", "first line\nsecond line"] {
                for (start, end) in [((2, 5), (25, 5)), ((25, 5), (2, 5))] {
                    let mut canvas = canvas(standard);
                    let conn = connection(start, end, label);
                    draw_route(&mut canvas, &conn, &[], &[], 0.0, 0.0).unwrap();
                    let output = canvas.finish(0).unwrap();
                    for line in label.split('\n') {
                        assert!(output.contains(line), "{output:?} missing {line:?}");
                    }
                    assert!(output.contains(canvas.chars.glyph(if end.0 > start.0 {
                        '▶'
                    } else {
                        '◀'
                    })));
                    assert!(canvas.labels_above.is_empty());
                }
            }
        }
    }

    // 34e39e0fd: sequence-label-arrowheads, both directions and bidirectional.
    #[test]
    fn long_labels_preserve_horizontal_arrowheads_and_neighboring_routes() {
        for standard in [false, true] {
            for (start, end) in [((10, 5), (18, 5)), ((18, 5), (10, 5))] {
                for bidirectional in [false, true] {
                    let mut canvas = canvas(standard);
                    let mut conn = connection(start, end, "initializing...\n\n\nawaiting reply");
                    if bidirectional {
                        conn["srcArrow"] = "triangle".into();
                    }
                    // Sequence lifelines continue through inserted caption rows.
                    for y in 1..12 {
                        canvas.paint(9, y, '│');
                        canvas.paint(19, y, '│');
                    }
                    draw_route(&mut canvas, &conn, &[], &[], 0.0, 0.0).unwrap();
                    let neighbor = connection((10, 7), (18, 7), "");
                    draw_route(&mut canvas, &neighbor, &[], &[], 0.0, 0.0).unwrap();
                    assert_eq!(
                        canvas.get(end.0, end.1),
                        Some(canvas.chars.glyph(if end.0 > start.0 { '▶' } else { '◀' }))
                    );
                    if bidirectional {
                        assert_eq!(
                            canvas.get(start.0, start.1),
                            Some(canvas.chars.glyph(if end.0 > start.0 { '◀' } else { '▶' }))
                        );
                    }
                    assert_eq!(canvas.get(18, 7), Some(canvas.chars.glyph('▶')));
                    let (rows, labels) = canvas.rows_with_labels();
                    assert_eq!(rows.len(), 24);
                    assert_eq!(labels.len(), 4);
                    // Empty caption lines retain the lifelines and are not collapsed.
                    for y in [6, 7] {
                        assert_eq!(rows[y][9], canvas.chars.glyph('│'));
                        assert_eq!(rows[y][19], canvas.chars.glyph('│'));
                    }
                    let output = canvas.finish(0).unwrap();
                    assert!(output.contains("initializing..."));
                    assert!(output.contains("awaiting reply"));
                    assert_eq!(output, canvas.finish(0).unwrap());
                }
            }
        }
    }

    #[test]
    fn unicode_caption_collision_uses_runes_instead_of_bytes() {
        for standard in [false, true] {
            let mut canvas = canvas(standard);
            let conn = connection((10, 5), (18, 5), "sang Mỹ");
            draw_route(&mut canvas, &conn, &[], &[], 0.0, 0.0).unwrap();
            assert!(canvas.labels_above.is_empty());
            assert_eq!(canvas.rows[5][11..18].iter().collect::<String>(), "sang Mỹ");
            assert_eq!(canvas.get(18, 5), Some(canvas.chars.glyph('▶')));
        }
    }

    #[test]
    fn unicode_endpoint_labels_are_contiguous_and_aligned() {
        for standard in [false, true] {
            let mut canvas = canvas(standard);
            let mut conn = connection((2, 5), (25, 5), "");
            conn["srcArrow"] = "triangle".into();
            conn["srcLabel"] = serde_json::json!({"label": "Người dùng"});
            conn["dstLabel"] = serde_json::json!({"label": "Đăng nhập"});
            draw_route(&mut canvas, &conn, &[], &[], 0.0, 0.0).unwrap();
            assert_eq!(
                canvas.rows[4][2..12].iter().collect::<String>(),
                "Người dùng"
            );
            assert_eq!(
                canvas.rows[4][17..26].iter().collect::<String>(),
                "Đăng nhập"
            );
        }
    }

    #[test]
    fn shifted_destination_arrowhead_is_protected() {
        for standard in [false, true] {
            let mut canvas = canvas(standard);
            canvas.paint(18, 5, '│');
            let conn = connection((10, 5), (18, 5), "initializing...");
            draw_route(&mut canvas, &conn, &[], &[], 0.0, 0.0).unwrap();
            assert_eq!(canvas.get(17, 5), Some(canvas.chars.glyph('▶')));
            assert_eq!(canvas.get(18, 5), Some(canvas.chars.glyph('│')));
            assert_eq!(canvas.labels_above[&5][0].1, "initializing...");
        }
    }

    #[test]
    fn inserted_route_glyph_caption_rows_are_not_collapsed() {
        for standard in [false, true] {
            let mut canvas = canvas(standard);
            canvas.paint(3, 2, '│');
            canvas.paint(3, 3, '│');
            let glyph = canvas.chars.glyph('│');
            canvas.label_above(3, 3, &format!("{glyph}\n{glyph}"));
            assert_eq!(
                canvas.finish(0).unwrap(),
                format!("{glyph}\n{glyph}\n{glyph}\n{glyph}\n")
            );
        }
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn complete_original_go_target_ascii_outcomes() {
        let rows: Vec<Value> = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/target-ascii-source-v090.json"
        ))
        .unwrap();
        assert_eq!(rows.len(), 1142);
        for row in rows {
            let target: TargetDiagram = serde_json::from_value(row["diagram"].clone()).unwrap();
            // d2wasm.Render validates the complete target before selecting
            // the ASCII renderer and prefixes validation errors.
            let output = target
                .validate_render_target()
                .map_err(|error| format!("invalid diagram: {error}"))
                .and_then(|()| {
                    render(
                        &target.without_children(),
                        row["options"]["asciiMode"].as_str().unwrap_or("extended"),
                        row["options"]["scale"].as_f64(),
                    )
                });
            if let Some(expected) = row["error"].as_str() {
                assert_eq!(output.unwrap_err(), expected, "{}", row["name"]);
            } else {
                assert_eq!(
                    output.unwrap(),
                    row["output"].as_str().unwrap(),
                    "{}",
                    row["name"]
                );
            }
        }
    }

    #[test]
    fn composite_primary_key_badges_match_v0_10_1() {
        // d2ascii/asciishapes/sqltable.go DrawSQLTable, Unicode charset,
        // width 220 height 140, keys [0, 1]. Go's artist uses the canonical
        // "sql-table" spelling; this target keeps "sql_table".
        let target: TargetDiagram = serde_json::from_value(serde_json::json!({
            "shapes": [{
                "id": "users",
                "type": "sql_table",
                "label": "users",
                "width": 220,
                "height": 140,
                "primaryKey": [0, 1],
                "columns": [
                    {"name": {"label": "id"}, "type": {"label": "int"}},
                    {"name": {"label": "name"}, "type": {"label": "text"}}
                ]
            }]
        }))
        .unwrap();
        assert_eq!(
            render(&target, "extended", None).unwrap(),
            "┌──────────────────────┐\n\
             │        users         │\n\
             │                      │\n\
             ├──────────────────────┤\n\
             │id            int PK1 │\n\
             │name         text PK2 │\n\
             │                      │\n\
             └──────────────────────┘\n"
        );
    }

    #[test]
    fn table_clone_extended_matches_v0_10_1() {
        // oracle-cache target-ascii-source-v090.json `table-clone-extended-unset`.
        // Go artist output, extended charset. Constraint is an array; the
        // header stays the label and both columns survive the round trip.
        let target: TargetDiagram = serde_json::from_value(serde_json::json!({
            "shapes": [{
                "id": "a",
                "type": "sql_table",
                "label": "T",
                "pos": {"x": 0, "y": 0},
                "width": 187,
                "height": 108,
                "fontSize": 20,
                "columns": [
                    {
                        "name": {"label": "id", "fontSize": 0},
                        "type": {"label": "int", "fontSize": 0},
                        "constraint": ["primary_key"]
                    },
                    {
                        "name": {"label": "value", "fontSize": 0},
                        "type": {"label": "string", "fontSize": 0}
                    }
                ]
            }]
        }))
        .unwrap();
        assert_eq!(
            render(&target, "extended", None).unwrap(),
            "┌──────────────────┐\n\
             │        T         │\n\
             │                  │\n\
             ├──────────────────┤\n\
             │id            int │\n\
             │value      string │\n\
             └──────────────────┘\n"
        );
    }

    #[test]
    fn sequence_v2_captions_match_v0_10_1() {
        // d2ascii.go Render sequence passes, pinned to d2ascii/sequence_test.go
        // TestSequenceBranchCaptionsAndRoutes plus a numbered activation
        // (`shape: sequence-diagram {numbered: true}` and `client -> service.work`).
        // Go artist: d2-v0.10.1 d2ascii.NewASCIIartist().Render, both charsets.
        let target: TargetDiagram =
            serde_json::from_str(include_str!("../tests/fixtures/ascii-sequence-v0101.json"))
                .unwrap();
        assert_eq!(
            render(&target, "extended", None).unwrap(),
            include_str!("../tests/fixtures/ascii-sequence-v0101-extended.txt")
        );
        assert_eq!(
            render(&target, "standard", None).unwrap(),
            include_str!("../tests/fixtures/ascii-sequence-v0101-standard.txt")
        );
    }

    #[test]
    fn sequence_span_caption_clears_the_lifeline_and_sits_outside_a_narrow_bar() {
        // d2ascii.go span interior clear plus captionWidth >= spanWidth.
        // Go v0.10.1 artist, charset.Unicode, on this same JSON.
        let target: TargetDiagram = serde_json::from_str(
            r#"{"shapes":[{"id":"a","type":"rectangle","sequenceRole":"actor","label":"a","pos":{"x":20,"y":10},"width":60,"height":30,"opacity":1,"labelPosition":"INSIDE_MIDDLE_CENTER","labelWidth":10,"labelHeight":16,"zIndex":1,"level":1,"color":"N1"},{"id":"bar","type":"rectangle","sequenceRole":"span","label":"work","pos":{"x":40,"y":50},"width":12,"height":40,"opacity":1,"labelPosition":"INSIDE_MIDDLE_CENTER","labelWidth":32,"labelHeight":16,"zIndex":4,"level":2,"color":"N1"}],"connections":[{"id":"life","sequenceRole":"lifeline","opacity":1,"srcArrow":"none","dstArrow":"none","label":"","route":[{"x":46,"y":40},{"x":46,"y":100}]}]}"#,
        )
        .unwrap();
        assert_eq!(
            render(&target, "extended", None).unwrap(),
            "┌────┐  \n│ a│ │  \n└─┌┐─┘  \n  ││work\n  └┘    \n   │    \n"
        );
    }

    #[test]
    fn sequence_message_caption_uses_motion_label_anchor() {
        // d2target.Connection.GetLabelTopLeft returns MotionLabel when set.
        // Go v0.10.1 artist, charset.Unicode, on this same JSON. Without the
        // anchor the numbered caption is centered on the wire.
        let target: TargetDiagram = serde_json::from_str(
            r#"{"shapes":[{"id":"a","type":"rectangle","sequenceRole":"actor","label":"a","pos":{"x":10,"y":10},"width":40,"height":24,"opacity":1,"labelPosition":"INSIDE_MIDDLE_CENTER","labelWidth":8,"labelHeight":16,"zIndex":1,"level":1},{"id":"b","type":"rectangle","sequenceRole":"actor","label":"b","pos":{"x":140,"y":10},"width":40,"height":24,"opacity":1,"labelPosition":"INSIDE_MIDDLE_CENTER","labelWidth":8,"labelHeight":16,"zIndex":1,"level":1}],"connections":[{"id":"m","sequenceRole":"message","sequenceNumber":1,"opacity":1,"label":"go","labelPosition":"OUTSIDE_TOP_CENTER","labelWidth":16,"labelHeight":16,"srcArrow":"none","dstArrow":"triangle","route":[{"x":30,"y":80},{"x":160,"y":80}],"motionLabel":{"x":40,"y":50,"opacity":1}}]}"#,
        )
        .unwrap();
        assert_eq!(
            render(&target, "extended", None).unwrap(),
            "┌a─┐         ┌b─┐\n└──┘         └──┘\n  1. go          \n  ─────────────▶ \n"
        );
    }
}
