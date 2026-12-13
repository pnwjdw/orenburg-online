//! Bounded exterior construction in model XZ. The offset is a clearance from
//! an actual triangle envelope, not a generic head box or a front-width clamp.
use bevy::prelude::*;

fn clip_axis(points: &[Vec3], axis: usize, bound: f32, above: bool) -> Vec<Vec3> {
    let mut result = Vec::new();
    for i in 0..points.len() {
        let a = points[i];
        let b = points[(i + 1) % points.len()];
        let inside_a = if above {
            a[axis] >= bound
        } else {
            a[axis] <= bound
        };
        let inside_b = if above {
            b[axis] >= bound
        } else {
            b[axis] <= bound
        };
        if inside_a {
            result.push(a);
        }
        if inside_a != inside_b {
            result.push(a.lerp(b, (bound - a[axis]) / (b[axis] - a[axis])));
        }
    }
    result
}

pub(super) fn height_band(triangles: &[[Vec3; 3]], low: f32, high: f32) -> Vec<Vec3> {
    triangles
        .iter()
        .flat_map(|triangle| clip_axis(&clip_axis(triangle, 1, low, true), 1, high, false))
        .collect()
}

const TUBE_AND_GAP: f32 = 0.0016 + 0.003;

fn local_front(triangles: &[[Vec3; 3]], low: Vec2, high: Vec2) -> Result<f32, &'static str> {
    let mut front = f32::NEG_INFINITY;
    for triangle in triangles {
        let mut polygon = triangle.to_vec();
        for axis in 0..2 {
            polygon = clip_axis(&polygon, axis, low[axis], true);
            polygon = clip_axis(&polygon, axis, high[axis], false);
        }
        for point in polygon {
            front = front.max(point.z);
        }
    }
    if !front.is_finite() {
        return Err("local eyewear surface unavailable");
    }
    Ok(front)
}

pub(super) fn bridge(eyes: [Vec3; 2], radius: f32, front: f32, bridge_front: f32) -> Vec<Vec3> {
    let left = eyes[0].x + radius;
    let right = eyes[1].x - radius;
    let y = (eyes[0].y + eyes[1].y) * 0.5;
    vec![
        Vec3::new(left, eyes[0].y, front),
        Vec3::new(left + (right - left) * 0.3, y + 0.006, bridge_front),
        Vec3::new(left + (right - left) * 0.7, y + 0.006, bridge_front),
        Vec3::new(right, eyes[1].y, front),
    ]
}

pub(super) fn front_profile(
    triangles: &[[Vec3; 3]],
    eyes: [Vec3; 2],
    radius: Vec2,
) -> Result<(f32, Vec<Vec3>), &'static str> {
    // Every point within 3 mm of either tube projects into these rectangles.
    // Keeping the tube's rear behind neither rectangle's front is therefore a
    // conservative full-surface gap, without sampling only original vertices.
    let extent = radius + Vec2::splat(TUBE_AND_GAP);
    let front = eyes.iter().try_fold(f32::NEG_INFINITY, |front, eye| {
        local_front(triangles, eye.truncate() - extent, eye.truncate() + extent)
            .map(|value| front.max(value))
    })? + TUBE_AND_GAP;
    let y_low = eyes[0].y.min(eyes[1].y);
    let y_high = (eyes[0].y + eyes[1].y) * 0.5 + 0.006;
    let bridge_front = local_front(
        triangles,
        Vec2::new(eyes[0].x + radius.x, y_low) - Vec2::splat(TUBE_AND_GAP),
        Vec2::new(eyes[1].x - radius.x, y_high) + Vec2::splat(TUBE_AND_GAP),
    )? + TUBE_AND_GAP;
    if bridge_front > front + 1e-6 {
        return Err("upper nose needs a different eyewear profile");
    }
    Ok((front, bridge(eyes, radius.x, front, bridge_front)))
}

fn turn(a: Vec2, b: Vec2, c: Vec2) -> f32 {
    (b - a).perp_dot(c - a)
}

fn envelope(points: &[Vec3]) -> Result<Vec<Vec2>, &'static str> {
    let mut points: Vec<_> = points.iter().map(|p| Vec2::new(p.x, p.z)).collect();
    points.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    points.dedup();
    let mut lower = Vec::new();
    for point in &points {
        while lower.len() >= 2
            && turn(lower[lower.len() - 2], lower[lower.len() - 1], *point) <= 0.0
        {
            lower.pop();
        }
        lower.push(*point);
    }
    let mut upper = Vec::new();
    for point in points.iter().rev() {
        while upper.len() >= 2
            && turn(upper[upper.len() - 2], upper[upper.len() - 1], *point) <= 0.0
        {
            upper.pop();
        }
        upper.push(*point);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    if !(3..=256).contains(&lower.len()) {
        return Err("unsupported temple contour complexity");
    }
    let hull = lower;
    let mut offset = Vec::with_capacity(hull.len());
    for i in 0..hull.len() {
        let a = (hull[i] - hull[(i + hull.len() - 1) % hull.len()]).normalize();
        let b = (hull[(i + 1) % hull.len()] - hull[i]).normalize();
        let na = Vec2::new(a.y, -a.x);
        let nb = Vec2::new(b.y, -b.x);
        let denominator = 1.0 + na.dot(nb);
        if denominator < 1e-5 {
            return Err("degenerate temple contour corner");
        }
        let shift = (na + nb) * (0.0046 / denominator);
        if !shift.is_finite() || shift.length() > 0.03 {
            return Err("unsupported sharp head contour");
        }
        offset.push(hull[i] + shift);
    }
    Ok(offset)
}

fn temple(
    hull: &[Vec2],
    start: Vec2,
    eye_y: f32,
    end: f32,
    left: bool,
) -> Result<Vec<Vec3>, &'static str> {
    let sign = if left { 1.0 } else { -1.0 };
    // A short rearward hinge joins the actual rim. Lateral wrapping starts
    // behind the 10-mm front slab rather than recreating the old broad wings.
    let hinge = start - Vec2::Y * 0.012;
    // Tangent supports the whole convex envelope. Consequently its full
    // segment, not merely its endpoints, is outside the clearance contour.
    let tangent = hull
        .iter()
        .enumerate()
        .filter(|(_, point)| {
            let point = **point;
            point.y < hinge.y + 1e-6
                && hull
                    .iter()
                    .all(|p| sign * (point - hinge).perp_dot(*p - hinge) >= -1e-8)
        })
        .min_by(|(_, a), (_, b)| {
            a.distance_squared(hinge)
                .total_cmp(&b.distance_squared(hinge))
        })
        .map(|(index, _)| index)
        .ok_or("no exterior temple tangent")?;
    let terminal = end - 0.004;
    let mut chain = vec![start, hinge];
    for step in 0..hull.len() {
        let index = if left {
            (tangent + step) % hull.len()
        } else {
            (tangent + hull.len() - step) % hull.len()
        };
        let point = hull[index];
        chain.push(point);
        if point.y <= terminal {
            break;
        }
    }
    if chain.last().is_none_or(|p| p.y > terminal) {
        return Err("head contour does not reach rear temple");
    }
    let mut path = Vec::new();
    let mut append = |point: Vec2| {
        let drop = if point.y >= end + 0.020 {
            0.0
        } else if point.y >= end {
            (end + 0.020 - point.y) * 0.4
        } else {
            0.008 + (end - point.y) * 2.5
        };
        let point = Vec3::new(point.x, eye_y - drop, point.y);
        if path
            .last()
            .is_none_or(|last: &Vec3| last.distance_squared(point) > 1e-12)
        {
            path.push(point);
        }
    };
    append(start);
    for pair in chain.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if b.y > a.y + 1e-6 {
            return Err("temple contour reverses toward face");
        }
        for depth in [end + 0.020, end, terminal] {
            if depth < a.y && depth >= b.y {
                append(a.lerp(b, (depth - a.y) / (b.y - a.y)));
            }
        }
        if b.y <= terminal {
            break;
        }
        append(b);
    }
    Ok(path)
}

pub(super) fn temples(
    band: &[Vec3],
    triangles: &[[Vec3; 3]],
    eyes: [Vec3; 2],
    radius: f32,
    front: f32,
    end: f32,
) -> Result<[Vec<Vec3>; 2], &'static str> {
    let mut hulls = [Vec::new(), Vec::new()];
    for side in 0..2 {
        let side_band = if triangles.is_empty() {
            band.to_vec()
        } else {
            let outer_x = eyes[side].x + if side == 0 { -radius } else { radius };
            // Whole actual arm height: level hinge, then the measured rear hook
            // drops by 18 mm. The central nose is not an obstacle for a lateral
            // arm, and must not enter its convex supporting envelope.
            let mut points = Vec::new();
            for triangle in triangles {
                let polygon = clip_axis(triangle, 1, eyes[side].y - 0.018 - TUBE_AND_GAP, true);
                let polygon = clip_axis(&polygon, 1, eyes[side].y + TUBE_AND_GAP, false);
                points.extend(clip_axis(
                    &polygon,
                    0,
                    outer_x
                        + if side == 0 {
                            TUBE_AND_GAP
                        } else {
                            -TUBE_AND_GAP
                        },
                    side != 0,
                ));
            }
            points
        };
        hulls[side] = envelope(&side_band)?;
    }
    Ok([
        temple(
            &hulls[0],
            Vec2::new(eyes[0].x - radius, front),
            eyes[0].y,
            end,
            true,
        )?,
        temple(
            &hulls[1],
            Vec2::new(eyes[1].x + radius, front),
            eyes[1].y,
            end,
            false,
        )?,
    ])
}
