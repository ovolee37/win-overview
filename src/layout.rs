//! Rasterberechnung und Navigation, ohne jede Windows-Abhängigkeit.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
}

impl Rect {
    /// Zwischenstand auf dem Weg nach `to`, `t` von 0 bis 1
    pub fn toward(&self, to: Rect, t: f32) -> Rect {
        let mix = |a: f32, b: f32| a + (b - a) * t;
        Rect { x: mix(self.x, to.x), y: mix(self.y, to.y), w: mix(self.w, to.w), h: mix(self.h, to.h) }
    }
}

/// Verkleinertes `thumb` mitten in der Taskleiste. Sie ist der Streifen, den `work` vom ganzen
/// Monitor `full` frei lässt. Ohne Streifen (automatisch ausgeblendet) gilt der untere Rand.
pub fn dock(full: Rect, work: Rect, thumb: Rect, least: f32) -> Rect {
    let (cx, cy) = full.center();
    let left = work.x - full.x;
    let top = work.y - full.y;
    let right = full.w - left - work.w;
    let bottom = full.h - top - work.h;
    let side = left.max(right).max(top);
    let (x, y, thick) = if bottom > 0.0 || side <= 0.0 {
        (cx, full.y + full.h - bottom / 2.0, bottom)
    } else if side == top {
        (cx, full.y + top / 2.0, top)
    } else if side == left {
        (full.x + left / 2.0, cy, left)
    } else {
        (full.x + full.w - right / 2.0, cy, right)
    };
    let k = thick.max(least) / thumb.w.max(thumb.h).max(1.0);
    let (w, h) = (thumb.w * k, thumb.h * k);
    Rect { x: x - w / 2.0, y: y - h / 2.0, w, h }
}

/// Eine Kachel: `cell` umfasst Titelzeile und Vorschau, `thumb` nur die Vorschau.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cell {
    pub cell: Rect,
    pub thumb: Rect,
}

impl Cell {
    /// Vergrößert die Kachel um ihre Mitte. Sie bleibt in `bounds` und wächst höchstens so weit,
    /// dass sie die Nachbarn im Abstand `gap` nicht verdeckt.
    pub fn grown(&self, factor: f32, bounds: Rect, gap: f32) -> Cell {
        let c = self.cell;
        let limit = |len: f32, room: f32| (1.0 + 1.6 * gap / len.max(1.0)).min(room / len.max(1.0));
        let k = factor.min(limit(c.w, bounds.w)).min(limit(c.h, bounds.h)).max(1.0);
        let place = |mid: f32, len: f32, from: f32, room: f32| (mid - len / 2.0).min(from + room - len).max(from);
        let (w, h) = (c.w * k, c.h * k);
        let x = place(c.center().0, w, bounds.x, bounds.w);
        let y = place(c.center().1, h, bounds.y, bounds.h);
        let t = self.thumb;
        let thumb = Rect { x: x + (t.x - c.x) * k, y: y + (t.y - c.y) * k, w: t.w * k, h: t.h * k };
        Cell { cell: Rect { x, y, w, h }, thumb }
    }
}

/// Ein Fenster für die Anordnung: Originalgröße und gewünschter Größenfaktor
#[derive(Clone, Copy, Debug, Default)]
pub struct Item {
    pub w: f32,
    pub h: f32,
    pub weight: f32,
    /// Mitte auf dem Desktop, relativ zur Monitormitte (-0.5 bis 0.5)
    pub home: (f32, f32),
    /// Feste Kennung für eine stabile Reihenfolge
    pub id: isize,
}

/// Verteilt Fenster in Zeilen. Probiert alle Zeilenzahlen und nimmt die mit der größten
/// sichtbaren Vorschaufläche. `weight` gilt relativ zu den anderen Fenstern. Über die
/// Originalgröße hinaus wächst ein Fenster nur mit einem Faktor über 1.
pub fn grid(items: &[Item], area: Rect, gap: f32, header: f32) -> Vec<Cell> {
    let mut best: (f32, Vec<Cell>) = (-1.0, vec![Cell::default(); items.len()]);
    // Sehr schmale oder breite Fenster bekommen eine Zelle, in die auch ein Titel passt.
    let aspect: Vec<f32> = items.iter().map(|s| (s.w / s.h.max(1.0)).clamp(0.7, 3.0)).collect();
    let share = |i: usize| aspect[i] * items[i].weight;
    let total: f32 = (0..items.len()).map(share).sum();
    for wanted in 1..=items.len() {
        let mut rows: Vec<Vec<usize>> = vec![vec![]; wanted];
        let mut sum = 0.0;
        for i in 0..items.len() {
            let r = ((sum + share(i) / 2.0) / total * wanted as f32) as usize;
            rows[r.min(wanted - 1)].push(i);
            sum += share(i);
        }
        rows.retain(|r| !r.is_empty());
        let gaps = gap * (rows.len() - 1) as f32;
        let tallest: f32 = rows.iter().map(|r| r.iter().map(|&i| items[i].weight).fold(0.0, f32::max)).sum();
        // Gemeinsame Grundhöhe aller Zeilen, damit die Faktoren über Zeilen hinweg vergleichbar sind
        let mut base = (area.h - gaps - header * rows.len() as f32) / tallest;
        for r in &rows {
            let row_gaps = gap * (r.len() - 1) as f32;
            base = base.min((area.w - row_gaps) / r.iter().map(|&i| share(i)).sum::<f32>());
        }
        if base < 1.0 {
            continue;
        }
        let height = |i: usize| {
            let it = items[i];
            (it.weight * base).min(it.h * it.weight.max(1.0)).max(1.0)
        };
        let row_height = |r: &[usize]| r.iter().map(|&i| height(i)).fold(0.0, f32::max) + header;
        let used: f32 = rows.iter().map(|r| row_height(r)).sum::<f32>() + gaps;
        let mut y = area.y + (area.h - used) / 2.0;
        let mut cells = vec![Cell::default(); items.len()];
        let mut score = 0.0;
        for row in &rows {
            let rh = row_height(row);
            let width: f32 = row.iter().map(|&i| aspect[i] * height(i)).sum::<f32>() + gap * (row.len() - 1) as f32;
            let mut x = area.x + (area.w - width) / 2.0;
            for &i in row {
                let h = height(i);
                let cell = Rect { x, y: y + (rh - h - header) / 2.0, w: aspect[i] * h, h: h + header };
                let (sw, sh) = (items[i].w.max(1.0), items[i].h.max(1.0));
                let k = (cell.w / sw).min(h / sh);
                let (w, th) = (sw * k, sh * k);
                let thumb = Rect { x: x + (cell.w - w) / 2.0, y: cell.y + header + (h - th) / 2.0, w, h: th };
                score += w * th;
                cells[i] = Cell { cell, thumb };
                x += cell.w + gap;
            }
            y += rh + gap;
        }
        if score > best.0 {
            best = (score, cells);
        }
    }
    best.1
}

/// Anordnung wie in KDE Plasma: Alle Fenster schrumpfen um denselben Faktor, große bleiben also
/// groß und kleine klein. Das größte liegt in der Mitte, die übrigen legen sich dicht darum,
/// möglichst auf der Seite, auf der sie auch auf dem Desktop liegen.
pub fn natural(items: &[Item], area: Rect, gap: f32, header: f32) -> Vec<Cell> {
    if items.is_empty() {
        return vec![];
    }
    let long = |i: &Item| i.w.max(i.h).max(1.0);
    let longest = items.iter().map(long).fold(1.0, f32::max);
    let sizes = |k: f32| -> Vec<(f32, f32)> {
        items
            .iter()
            .map(|i| {
                // Winzige Fenster schrumpfen weniger, damit sie erkennbar bleiben.
                let boost = (longest * SMALLEST / long(i)).max(1.0);
                let f = (k * boost).min(1.0) * i.weight;
                (i.w.max(1.0) * f, i.h.max(1.0) * f)
            })
            .collect()
    };
    // Größtes zuerst, bei Gleichstand nach Kennung. So bleibt die Anordnung bei jedem Öffnen gleich.
    let mut order: Vec<usize> = (0..items.len()).collect();
    let full = sizes(1.0);
    order.sort_by(|&a, &b| {
        (full[b].0 * full[b].1).total_cmp(&(full[a].0 * full[a].1)).then(items[a].id.cmp(&items[b].id))
    });
    let attempt = |k: f32| pack(items, &sizes(k), &order, area, gap, header);
    if let Some(cells) = attempt(1.0) {
        return cells;
    }
    let (mut low, mut high, mut best) = (0.0, 1.0, None);
    for _ in 0..10 {
        let k = (low + high) / 2.0;
        match attempt(k) {
            Some(cells) => (low, best) = (k, Some(cells)),
            None => high = k,
        }
    }
    // Bei extrem vielen Fenstern passt nur noch das Raster.
    best.unwrap_or_else(|| grid(items, area, gap, header))
}

/// Kleinste Kantenlänge im Verhältnis zum größten Fenster
const SMALLEST: f32 = 0.3;

/// Legt die Fenster nacheinander an die schon liegenden an. None, wenn der Platz nicht reicht.
fn pack(items: &[Item], sizes: &[(f32, f32)], order: &[usize], area: Rect, gap: f32, header: f32) -> Option<Vec<Cell>> {
    let mut placed: Vec<Rect> = Vec::with_capacity(items.len());
    // Umgebendes Rechteck: links, oben, rechts, unten
    let mut bounds = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let grow = |b: (f32, f32, f32, f32), r: &Rect| (b.0.min(r.x), b.1.min(r.y), b.2.max(r.x + r.w), b.3.max(r.y + r.h));
    for &i in order {
        // Schmale Fenster bekommen eine Zelle, in die auch ein Titel passt.
        let (w, h) = (sizes[i].0.max(header * 4.0), sizes[i].1 + header);
        let at = |x, y| Rect { x, y, w, h };
        let mut best: Option<(f32, Rect)> = None;
        let mut consider = |r: Rect| {
            let b = grow(bounds, &r);
            let (bw, bh) = ((b.2 - b.0) / area.w, (b.3 - b.1) / area.h);
            if bw > 1.0 || bh > 1.0 {
                return;
            }
            let (x, y) = r.center();
            let (x, y) = (x / area.w, y / area.h);
            let home = items[i].home;
            let cost = bw.max(bh) + 0.3 * (bw + bh) + 0.5 * x.hypot(y) + 0.25 * (x - home.0).hypot(y - home.1);
            if best.is_some_and(|b| b.0 <= cost) {
                return;
            }
            let free = placed.iter().all(|p| {
                let e = gap - 0.01;
                r.x >= p.x + p.w + e || p.x >= r.x + r.w + e || r.y >= p.y + p.h + e || p.y >= r.y + r.h + e
            });
            if free {
                best = Some((cost, r));
            }
        };
        if placed.is_empty() {
            consider(at(-w / 2.0, -h / 2.0));
        }
        for p in &placed {
            let (right, bottom) = (p.x + p.w, p.y + p.h);
            let (cx, cy) = p.center();
            for y in [p.y, cy - h / 2.0, bottom - h, cy + gap / 2.0, cy - gap / 2.0 - h, bottom + gap, p.y - gap - h] {
                consider(at(right + gap, y));
                consider(at(p.x - gap - w, y));
            }
            for x in [p.x, cx - w / 2.0, right - w, cx + gap / 2.0, cx - gap / 2.0 - w] {
                consider(at(x, bottom + gap));
                consider(at(x, p.y - gap - h));
            }
        }
        let r = best?.1;
        bounds = grow(bounds, &r);
        placed.push(r);
    }
    // Das Ganze mittig auf die Fläche schieben
    let dx = area.x + (area.w - bounds.0 - bounds.2) / 2.0;
    let dy = area.y + (area.h - bounds.1 - bounds.3) / 2.0;
    let mut cells = vec![Cell::default(); items.len()];
    for (&i, r) in order.iter().zip(&placed) {
        let cell = Rect { x: r.x + dx, y: r.y + dy, ..*r };
        let (w, h) = sizes[i];
        cells[i] = Cell { cell, thumb: Rect { x: cell.x + (cell.w - w) / 2.0, y: cell.y + header, w, h } };
    }
    Some(cells)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

/// Nächste Kachel in Pfeilrichtung, auch über Monitorgrenzen hinweg.
pub fn navigate(cells: &[Rect], from: usize, dir: Dir) -> usize {
    let Some(start) = cells.get(from) else { return 0 };
    let (cx, cy) = start.center();
    let mut best = (f32::MAX, from);
    for (i, c) in cells.iter().enumerate() {
        let (x, y) = c.center();
        let (ahead, aside) = match dir {
            Dir::Left => (cx - x, (y - cy).abs()),
            Dir::Right => (x - cx, (y - cy).abs()),
            Dir::Up => (cy - y, (x - cx).abs()),
            Dir::Down => (y - cy, (x - cx).abs()),
        };
        // Links und rechts bleiben in der Zeile, hoch und runter wechseln sie.
        let same_row = c.y < start.y + start.h && start.y < c.y + c.h;
        let ok = match dir {
            Dir::Left | Dir::Right => ahead > 1.0 && same_row,
            Dir::Up | Dir::Down => ahead > start.h.min(c.h) / 2.0,
        };
        let cost = ahead * if matches!(dir, Dir::Up | Dir::Down) { 3.0 } else { 1.0 } + aside;
        if ok && cost < best.0 {
            best = (cost, i);
        }
    }
    // Am Zeilenende weiter zur nächsten oder vorherigen Kachel
    match dir {
        Dir::Right if best.1 == from => (from + 1) % cells.len(),
        Dir::Left if best.1 == from => (from + cells.len() - 1) % cells.len(),
        _ => best.1,
    }
}

/// Nächster Eintrag der Reihe nach, am Ende wieder von vorn
pub fn cycle(shown: &[usize], from: Option<usize>, back: bool) -> Option<usize> {
    let n = shown.len();
    match shown.iter().position(|&i| Some(i) == from) {
        Some(p) => Some(shown[(p + if back { n - 1 } else { 1 }) % n]),
        None => shown.first().copied(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect { x: 100.0, y: 50.0, w: 1800.0, h: 900.0 };

    #[test]
    fn cells_stay_inside_and_do_not_overlap() {
        for n in 0..40usize {
            let sizes: Vec<_> = (0..n)
                .map(|i| {
                    let (w, h) = [(1920.0, 1080.0), (400.0, 1000.0), (800.0, 600.0), (3000.0, 300.0)][i % 4];
                    Item { w, h, weight: [1.0, 2.5, 0.4][i % 3], home: (0.2 - (i % 5) as f32 * 0.1, 0.0), id: i as isize }
                })
                .collect();
            for g in [grid(&sizes, AREA, 20.0, 30.0), natural(&sizes, AREA, 20.0, 30.0)] {
            assert_eq!(g.len(), n);
            for (i, a) in g.iter().enumerate() {
                let (c, t) = (a.cell, a.thumb);
                assert!(c.x >= AREA.x - 0.1 && c.x + c.w <= AREA.x + AREA.w + 0.1, "{n} {c:?}");
                assert!(c.y >= AREA.y - 0.1 && c.y + c.h <= AREA.y + AREA.h + 0.1, "{n} {c:?}");
                assert!(t.w > 0.0 && t.x >= c.x - 0.1 && t.y >= c.y + 30.0 - 0.1);
                let k = sizes[i].w / sizes[i].h;
                assert!((t.w / t.h / k - 1.0).abs() < 0.01, "Seitenverhältnis");
                for b in &g[..i] {
                    let b = b.cell;
                    let apart = c.x >= b.x + b.w - 0.1 || b.x >= c.x + c.w - 0.1 || c.y >= b.y + b.h - 0.1 || b.y >= c.y + c.h - 0.1;
                    assert!(apart, "{n}: {c:?} {b:?}");
                }
            }
            }
        }
    }

    #[test]
    fn grown_stays_in_bounds_and_off_neighbours() {
        let bounds = Rect { x: 0.0, y: 0.0, w: 1000.0, h: 800.0 };
        let cell = |x, y, w, h| Cell { cell: Rect { x, y, w, h }, thumb: Rect { x, y: y + 36.0, w, h: h - 36.0 } };
        // Genug Platz: genau 110 %, Mitte bleibt
        let g = cell(400.0, 300.0, 200.0, 100.0).grown(1.1, bounds, 56.0);
        assert!((g.cell.w - 220.0).abs() < 0.01 && (g.cell.h - 110.0).abs() < 0.01);
        assert!((g.cell.center().0 - 500.0).abs() < 0.01 && (g.cell.center().1 - 350.0).abs() < 0.01);
        assert!((g.thumb.y - g.cell.y - 36.0 * 1.1).abs() < 0.01);
        // Fast bildfüllend und in der Ecke: bleibt im Rahmen
        for c in [cell(20.0, 10.0, 960.0, 780.0), cell(0.0, 0.0, 300.0, 200.0)] {
            let g = c.grown(1.1, bounds, 56.0).cell;
            assert!(g.x >= 0.0 && g.y >= 0.0 && g.x + g.w <= 1000.01 && g.y + g.h <= 800.01);
            assert!(g.w >= c.cell.w);
        }
        // Breite Kachel: je Seite höchstens der Abstand
        let g = cell(1000.0, 100.0, 2000.0, 300.0).grown(1.1, Rect { w: 4000.0, ..bounds }, 56.0);
        assert!(1000.0 - g.cell.x < 56.0);
    }

    #[test]
    fn docking() {
        let full = Rect { x: 0.0, y: 0.0, w: 1000.0, h: 800.0 };
        let thumb = Rect { x: 100.0, y: 100.0, w: 400.0, h: 200.0 };
        let at = |work| dock(full, work, thumb, 40.0);
        let d = at(Rect { h: 740.0, ..full });
        assert!(d.center() == (500.0, 770.0) && (d.w - 60.0).abs() < 0.01 && (d.h - 30.0).abs() < 0.01);
        assert_eq!(at(full).center(), (500.0, 800.0));
        assert_eq!(at(Rect { y: 50.0, h: 750.0, ..full }).center(), (500.0, 25.0));
        assert_eq!(at(Rect { x: 60.0, w: 940.0, ..full }).center(), (30.0, 400.0));
        assert_eq!(at(Rect { w: 940.0, ..full }).center(), (970.0, 400.0));
        assert_eq!(d.toward(thumb, 1.0), thumb);
        assert_eq!(d.toward(thumb, 0.0), d);
    }

    #[test]
    fn cycling() {
        assert_eq!(cycle(&[0, 2, 5], Some(2), false), Some(5));
        assert_eq!(cycle(&[0, 2, 5], Some(5), false), Some(0));
        assert_eq!(cycle(&[0, 2, 5], Some(0), true), Some(5));
        assert_eq!(cycle(&[3], None, false), Some(3));
        assert_eq!(cycle(&[], Some(1), true), None);
    }

    #[test]
    fn small_windows_are_not_enlarged() {
        let g = grid(&[Item { w: 300.0, h: 200.0, weight: 1.0, ..Default::default() }], AREA, 20.0, 30.0);
        assert_eq!((g[0].thumb.w, g[0].thumb.h), (300.0, 200.0));
    }

    #[test]
    fn weight_scales_relative_to_others() {
        let item = |weight| Item { w: 1920.0, h: 1080.0, weight, ..Default::default() };
        let g = grid(&[item(1.0), item(2.0), item(1.0), item(0.5)], AREA, 20.0, 30.0);
        let w: Vec<f32> = g.iter().map(|c| c.thumb.w).collect();
        assert!((w[1] / w[0] - 2.0).abs() < 0.01 && (w[3] / w[0] - 0.5).abs() < 0.01, "{w:?}");
    }

    #[test]
    fn natural_keeps_real_proportions_and_order() {
        let item = |w, h, id| Item { w, h, weight: 1.0, home: (0.0, 0.0), id };
        let mut items = vec![item(1900.0, 1000.0, 1), item(1200.0, 900.0, 2), item(1000.0, 700.0, 3), item(800.0, 600.0, 4), item(1200.0, 900.0, 5)];
        let a = natural(&items, AREA, 20.0, 30.0);
        for (i, c) in items.iter().zip(&a) {
            assert!((c.thumb.w / i.w - a[0].thumb.w / 1900.0).abs() < 0.001);
        }
        items.reverse();
        let mut b = natural(&items, AREA, 20.0, 30.0);
        b.reverse();
        assert_eq!(a, b);
    }

    #[test]
    fn arrows_reach_every_window() {
        for n in 1..25usize {
            let items: Vec<_> = (0..n)
                .map(|i| {
                    let (w, h) = [(1900.0, 1000.0), (800.0, 600.0), (1200.0, 900.0), (400.0, 700.0)][i % 4];
                    Item { w, h, weight: 1.0, home: (0.0, 0.0), id: i as isize }
                })
                .collect();
            let c: Vec<Rect> = natural(&items, AREA, 20.0, 30.0).iter().map(|c| c.cell).collect();
            let (mut seen, mut todo) = (vec![false; n], vec![0]);
            while let Some(i) = todo.pop() {
                if !std::mem::replace(&mut seen[i], true) {
                    todo.extend([Dir::Left, Dir::Right, Dir::Up, Dir::Down].map(|d| navigate(&c, i, d)));
                }
            }
            assert!(seen.iter().all(|&s| s), "{n}: {seen:?}");
        }
    }

    #[test]
    fn arrows() {
        // 0 1 2
        // 3 4
        let r = |x, y| Rect { x, y, w: 90.0, h: 90.0 };
        let c = [r(0.0, 0.0), r(100.0, 0.0), r(200.0, 0.0), r(50.0, 100.0), r(150.0, 100.0)];
        assert_eq!(navigate(&c, 0, Dir::Right), 1);
        assert_eq!(navigate(&c, 2, Dir::Right), 3);
        assert_eq!(navigate(&c, 0, Dir::Left), 4);
        assert_eq!(navigate(&c, 2, Dir::Down), 4);
        assert_eq!(navigate(&c, 3, Dir::Up), 0);
        assert_eq!(navigate(&c, 3, Dir::Down), 3);
    }
}
