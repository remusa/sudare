//! Display arrangement geometry — pure functions over desktop rectangles.
//!
//! Ported from the rules Monarch's Displays screen uses (snap to a neighbour's
//! edges/centre, keep monitors edge-touching, refuse overlaps) so the preview
//! widget and the profile loader can share one tested implementation.
//!
//! Everything here is in physical desktop pixels; no UI, no OS calls.

use crate::Rect;

/// Snap `pos` (the top-left of a monitor of `moving.0 x moving.1`) to the
/// edges and centres of the `others`, when within `tolerance` pixels.
/// Returns the snapped position; untouched axes are rounded to whole pixels.
pub fn snap_position(moving: (u32, u32), others: &[Rect], pos: (i32, i32), tolerance: f64) -> (i32, i32) {
    let nearest = |value: i32, candidates: &[i32]| -> f64 {
        let (mut best, mut best_dist) = (value as f64, f64::INFINITY);
        for &c in candidates {
            let d = (c as f64 - value as f64).abs();
            if d < best_dist {
                best_dist = d;
                best = c as f64;
            }
        }
        if best_dist <= tolerance {
            best
        } else {
            value as f64
        }
    };
    let xs: Vec<i32> = others
        .iter()
        .flat_map(|o| {
            let x = o.x;
            let w = o.width as i32;
            let mw = moving.0 as i32;
            [x - mw, x + w, x, x + w - mw, x + (w - mw) / 2]
        })
        .collect();
    let ys: Vec<i32> = others
        .iter()
        .flat_map(|o| {
            let y = o.y;
            let h = o.height as i32;
            let mh = moving.1 as i32;
            [y - mh, y + h, y, y + h - mh, y + (h - mh) / 2]
        })
        .collect();
    (nearest(pos.0, &xs).round() as i32, nearest(pos.1, &ys).round() as i32)
}

/// True when two rectangles share a positive area.
pub fn rectangles_overlap(a: &Rect, b: &Rect) -> bool {
    a.x < b.x + b.width as i32
        && b.x < a.x + a.width as i32
        && a.y < b.y + b.height as i32
        && b.y < a.y + a.height as i32
}

/// True when an edge of `a` coincides with an edge of `b` and they overlap on
/// the other axis (a corner-only contact does not count).
pub fn edges_touch(a: &Rect, b: &Rect) -> bool {
    ((a.x + a.width as i32 == b.x || b.x + b.width as i32 == a.x)
        && a.y < b.y + b.height as i32
        && b.y < a.y + a.height as i32)
        || ((a.y + a.height as i32 == b.y || b.y + b.height as i32 == a.y)
            && a.x < b.x + b.width as i32
            && b.x < a.x + a.width as i32)
}

/// True when every rectangle is overlap-free and the whole set is connected
/// through edge contact (a row of monitors with no gaps).
pub fn desktop_connected(rects: &[Rect]) -> bool {
    if rects.is_empty() {
        return false;
    }
    if rects.iter().enumerate().any(|(i, a)| {
        rects
            .iter()
            .skip(i + 1)
            .any(|b| rectangles_overlap(a, b))
    }) {
        return false;
    }
    let mut seen = vec![false; rects.len()];
    seen[0] = true;
    let mut changed = true;
    while changed {
        changed = false;
        for i in 0..rects.len() {
            if !seen[i] {
                continue;
            }
            for j in 0..rects.len() {
                if !seen[j] && edges_touch(&rects[i], &rects[j]) {
                    seen[j] = true;
                    changed = true;
                }
            }
        }
    }
    seen.iter().all(|&s| s)
}

/// The position `pos` should land on after a drag: if the moving monitor
/// (`moving` size, dropped at `pos`) already touches `others` without
/// overlapping, keep `pos`; otherwise pick the nearest non-overlapping
/// edge-touching candidate (sides and corners of the neighbours).
pub fn connected_position(moving: (u32, u32), others: &[Rect], pos: (i32, i32)) -> (i32, i32) {
    if others.is_empty() {
        return pos;
    }
    let at = Rect { x: pos.0, y: pos.1, width: moving.0, height: moving.1 };
    if others.iter().any(|o| edges_touch(&at, o)) && !others.iter().any(|o| rectangles_overlap(&at, o)) {
        return pos;
    }
    let clamp = |v: i32, lo: i32, hi: i32| v.max(lo).min(hi);
    let mut candidates: Vec<(i32, i32)> = Vec::new();
    for o in others {
        let ox = o.x;
        let oy = o.y;
        let ow = o.width as i32;
        let oh = o.height as i32;
        let mw = moving.0 as i32;
        let mh = moving.1 as i32;
        let x = clamp(pos.0, ox - mw + 1, ox + ow - 1);
        let y = clamp(pos.1, oy - mh + 1, oy + oh - 1);
        candidates.extend([
            (ox - mw, y),
            (ox + ow, y),
            (x, oy - mh),
            (x, oy + oh),
            // Corner-aligned alternatives can avoid another display blocking a side.
            (ox, oy - mh),
            (ox, oy + oh),
            (ox + ow - mw, oy - mh),
            (ox + ow - mw, oy + oh),
            (ox - mw, oy),
            (ox + ow, oy),
            (ox - mw, oy + oh - mh),
            (ox + ow, oy + oh - mh),
        ]);
    }
    let mut best: Option<((i32, i32), f64)> = None;
    for p in candidates {
        let r = Rect { x: p.0, y: p.1, width: moving.0, height: moving.1 };
        if others.iter().any(|o| rectangles_overlap(&r, o)) {
            continue;
        }
        let d = ((p.0 - pos.0) as f64).hypot((p.1 - pos.1) as f64);
        if best.map_or(true, |(_, bd)| d < bd) {
            best = Some((p, d));
        }
    }
    best.map(|(p, _)| p).unwrap_or(pos)
}

/// Close gaps left when a saved layout's monitors are partly gone (Monarch's
/// `closeDisconnectedGroups`): group rects by edge contact, keep the primary's
/// group (or the first one when no rect is flagged), then slide the nearest
/// other group against the attached set until everything is one connected
/// desktop. `Err` when no non-overlapping placement exists.
pub fn close_disconnected_groups(rects: &[Rect]) -> Result<Vec<Rect>, String> {
    let mut result: Vec<Rect> = rects.to_vec();
    if result.is_empty() || desktop_connected(&result) {
        return Ok(result);
    }
    // Groups of indices reachable through edge contact. Seeds are taken in
    // order, so group 0 holds the first rect: callers pass the primary first
    // and the primary's group is the one that stays put.
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut unassigned: Vec<usize> = (0..result.len()).collect();
    while !unassigned.is_empty() {
        let seed = unassigned.remove(0);
        let mut group = vec![seed];
        loop {
            let mut grew = false;
            let mut i = 0;
            while i < unassigned.len() {
                let j = unassigned[i];
                let touches = group.iter().any(|&g| {
                    edges_touch(&result[g], &result[j])
                        || (result[g].x == result[j].x
                            && result[g].y == result[j].y
                            && result[g].width == result[j].width
                            && result[g].height == result[j].height)
                });
                if touches {
                    group.push(j);
                    unassigned.remove(i);
                    grew = true;
                } else {
                    i += 1;
                }
            }
            if !grew {
                break;
            }
        }
        groups.push(group);
    }
    if groups.len() < 2 {
        return Ok(result);
    }
    // Keep the first group (the caller's order puts the primary first); move
    // the others against it while staying clear of everything already placed.
    let mut attached: Vec<usize> = groups.remove(0);
    while !groups.is_empty() {
        let mut best: Option<(i64, usize, i32, i32)> = None; // (dist, group, dx, dy)
        for (gi, group) in groups.iter().enumerate() {
            for &moving in group {
                for &anchor in &attached {
                    let a = result[anchor];
                    let m = result[moving];
                    let mw = m.width as i32;
                    let mh = m.height as i32;
                    let x = m.x.max(a.x - mw + 1).min(a.x + a.width as i32 - 1);
                    let y = m.y.max(a.y - mh + 1).min(a.y + a.height as i32 - 1);
                    let candidates = [
                        (a.x - mw, y),
                        (a.x + a.width as i32, y),
                        (x, a.y - mh),
                        (x, a.y + a.height as i32),
                        (a.x - mw, a.y),
                        (a.x + a.width as i32, a.y),
                        (a.x - mw, a.y + a.height as i32 - mh),
                        (a.x + a.width as i32, a.y + a.height as i32 - mh),
                        (a.x, a.y - mh),
                        (a.x, a.y + a.height as i32),
                        (a.x + a.width as i32 - mw, a.y - mh),
                        (a.x + a.width as i32 - mw, a.y + a.height as i32),
                    ];
                    for (px, py) in candidates {
                        let dx = px - m.x;
                        let dy = py - m.y;
                        // The whole group moves together.
                        let fits = group.iter().all(|&i| {
                            let r = result[i];
                            let moved = Rect { x: r.x + dx, y: r.y + dy, ..r };
                            moved.x.abs() <= 1_000_000
                                && moved.y.abs() <= 1_000_000
                                && result
                                    .iter()
                                    .enumerate()
                                    .filter(|(j, _)| !group.contains(j))
                                    .all(|(_, o)| !rectangles_overlap(&moved, o))
                        });
                        if !fits {
                            continue;
                        }
                        let d = (dx as i64) * (dx as i64) + (dy as i64) * (dy as i64);
                        if best.map_or(true, |(bd, ..)| d < bd) {
                            best = Some((d, gi, dx, dy));
                        }
                    }
                }
            }
        }
        let Some((_, gi, dx, dy)) = best else {
            return Err("cannot close gaps left by missing displays without overlap".to_string());
        };
        let group = groups.remove(gi);
        for &i in &group {
            result[i].x += dx;
            result[i].y += dy;
        }
        attached.extend(group);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: i32, y: i32, w: u32, h: u32) -> Rect {
        Rect { x, y, width: w, height: h }
    }

    #[test]
    fn close_disconnected_groups_slides_a_stray_monitor_against_the_first() {
        // Primary 0..3840; a stray monitor far to the right.
        let g = close_disconnected_groups(&[r(0, 0, 3840, 2160), r(9000, 0, 1920, 1080)]).unwrap();
        assert!(desktop_connected(&g));
        assert_eq!((g[0].x, g[0].y), (0, 0));
        // Already connected: unchanged.
        let same = vec![r(0, 0, 3840, 2160), r(3840, 0, 1920, 1080)];
        assert_eq!(close_disconnected_groups(&same).unwrap(), same);
        // Three monitors, one stray: all connected, no overlap.
        let three = vec![
            r(0, 0, 3840, 2160),
            r(3840, 0, 1920, 1080),
            r(12000, 5000, 1920, 1080),
        ];
        let out = close_disconnected_groups(&three).unwrap();
        assert!(desktop_connected(&out));
        assert_eq!((out[0].x, out[0].y), (0, 0));
    }

    #[test]
    fn overlap_and_touch_follow_rect_edges() {
        let a = r(0, 0, 1920, 1080);
        let b = r(1920, 0, 1920, 1080); // right edge
        let gap = r(1921, 0, 1920, 1080);
        let above = r(0, -1080, 1920, 1080);
        let corner = r(1920, 1080, 1920, 1080);
        let overlap = r(1900, 0, 1920, 1080);
        assert!(!rectangles_overlap(&a, &b));
        assert!(rectangles_overlap(&a, &overlap));
        assert!(edges_touch(&a, &b));
        assert!(edges_touch(&a, &above));
        assert!(!edges_touch(&a, &gap));
        assert!(!edges_touch(&a, &corner)); // corner touch only
        assert!(!edges_touch(&a, &overlap));
    }

    #[test]
    fn connected_requires_all_edges_touching() {
        let a = r(0, 0, 3840, 2160);
        let b = r(3840, 0, 1920, 1080);
        assert!(desktop_connected(&[a, b]));
        assert!(desktop_connected(&[a])); // a lone monitor is its own desktop
        let far = r(4000, 0, 1920, 1080);
        assert!(!desktop_connected(&[a, far]));
        let stacked = r(0, 2160, 1920, 1080);
        assert!(desktop_connected(&[a, b, stacked]));
    }

    #[test]
    fn snap_moves_within_tolerance_only() {
        let other = r(1920, 0, 1920, 1080);
        let moving = (1920, 1080);
        // 4 px from the right edge of `other` -> snaps to 1920.
        assert_eq!(snap_position(moving, &[other], (1924, 3), 10.0), (1920, 0));
        // 30 px away -> untouched, rounded.
        assert_eq!(snap_position(moving, &[other], (1950, 30), 10.0), (1950, 30));
        // Centre alignment: same centre x = 1920 + (1920-1920)/2 = 1920.
        assert_eq!(snap_position(moving, &[other], (1920, 0), 10.0), (1920, 0));
    }

    #[test]
    fn connected_position_joins_a_gap_and_keeps_a_touching_drop() {
        let others = [r(0, 0, 3840, 2160)];
        // Already touching: exact drop kept.
        assert_eq!(connected_position((1920, 1080), &others, (3840, 0)), (3840, 0));
        // Dropped with a gap: snaps to the nearest touching spot.
        assert_eq!(connected_position((1920, 1080), &others, (4000, 40)), (3840, 40));
        // Dropped overlapping: pushed to a non-overlapping side.
        let p = connected_position((1920, 1080), &others, (3000, 500));
        let dropped = Rect { x: p.0, y: p.1, width: 1920, height: 1080 };
        assert!(!rectangles_overlap(&dropped, &others[0]));
        assert!(edges_touch(&dropped, &others[0]));
    }

}
