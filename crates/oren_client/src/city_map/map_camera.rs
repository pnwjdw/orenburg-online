//! Screen transform shared by the native city map and the road inset.
use std::io;

type Point = [f64; 2];

/// Bounded rectangle in screen pixels or projected metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    min: Point,
    max: Point,
}

impl Rect {
    /// A rectangle with strictly positive finite width and height.
    pub fn new(min: Point, max: Point) -> io::Result<Self> {
        if !min.into_iter().chain(max).all(f64::is_finite)
            || max
                .into_iter()
                .zip(min)
                .any(|(high, low)| !(high - low).is_finite() || high <= low)
        {
            return Err(io::Error::other("invalid map bounds"));
        }
        Ok(Self { min, max })
    }

    /// Inclusive containment, in the rectangle's original coordinates.
    pub fn contains(self, position: Point) -> bool {
        (0..2).all(|axis| (self.min[axis]..=self.max[axis]).contains(&position[axis]))
    }

    fn middle(self) -> Point {
        std::array::from_fn(|axis| self.min[axis] + (self.max[axis] - self.min[axis]) * 0.5)
    }

    fn span(self) -> Point {
        std::array::from_fn(|axis| self.max[axis] - self.min[axis])
    }
}

/// View of North-up projected coordinates, +X east and +Z south.
#[derive(Clone, Copy, Debug)]
pub struct MapCamera {
    world: Rect,
    canvas: Rect,
    center: Point,
    metres_per_pixel: f64,
}

impl MapCamera {
    /// The inset has a fixed visible range and no overview padding.
    pub(super) fn inset(world: Rect, canvas: Rect) -> io::Result<Self> {
        let mut view = Self::overview(world, canvas)?;
        view.metres_per_pixel = world.span()[0] / canvas.span()[0];
        Ok(view)
    }

    /// Center the whole prepared city in the given ImGui drawing rectangle.
    pub fn overview(world: Rect, canvas: Rect) -> io::Result<Self> {
        let metres_per_pixel = fit(world, canvas);
        if !metres_per_pixel.is_finite() || metres_per_pixel <= 0.0 {
            return Err(io::Error::other("invalid map canvas scale"));
        }
        Ok(Self {
            world,
            canvas,
            center: world.middle(),
            metres_per_pixel,
        })
    }

    /// World XZ at a screen point, independent from canvas placement and UI DPI.
    pub fn world_at(self, pixel: Point) -> Point {
        let middle = self.canvas.middle();
        std::array::from_fn(|axis| {
            self.center[axis] + (pixel[axis] - middle[axis]) * self.metres_per_pixel
        })
    }

    /// Visible world rectangle in increasing X/Z coordinates.
    pub fn visible_world(self) -> [Point; 2] {
        [
            self.world_at(self.canvas.min),
            self.world_at(self.canvas.max),
        ]
    }

    /// Project XZ into the current screen space, preserving east and south.
    pub fn pixel_at(self, position: Point) -> Point {
        let middle = self.canvas.middle();
        std::array::from_fn(|axis| {
            middle[axis] + (position[axis] - self.center[axis]) / self.metres_per_pixel
        })
    }

    /// Pick only over the drawing area and the prepared map envelope.
    pub fn pick(self, cursor: Point) -> Option<Point> {
        if !self.canvas.contains(cursor) {
            return None;
        }
        let world = self.world_at(cursor);
        self.world.contains(world).then_some(world)
    }

    /// Show the streets around a signed destination without moving the actor.
    pub(super) fn focus(&mut self, xz: Point) {
        if self.world.contains(xz) {
            self.center = xz;
            self.metres_per_pixel = self.metres_per_pixel.min(1.5);
            self.clamp_center();
        }
    }

    /// Move the map with the pointer and keep the visible center on the city.
    pub fn drag(&mut self, delta_pixels: Point) {
        if !delta_pixels.into_iter().all(f64::is_finite) {
            return;
        }
        self.center = std::array::from_fn(|axis| {
            self.center[axis] - delta_pixels[axis] * self.metres_per_pixel
        });
        self.clamp_center();
    }

    /// Zoom about the point under the pointer.
    pub fn zoom(&mut self, cursor: Point, wheel_steps: f64) {
        if !wheel_steps.is_finite() || !self.canvas.contains(cursor) {
            return;
        }
        let scale = (self.metres_per_pixel * 1.22_f64.powf(-wheel_steps.clamp(-12.0, 12.0))).clamp(
            0.75_f64.min(fit(self.world, self.canvas)),
            fit(self.world, self.canvas),
        );
        let anchor = self.world_at(cursor);
        let middle = self.canvas.middle();
        self.center =
            std::array::from_fn(|axis| anchor[axis] - (cursor[axis] - middle[axis]) * scale);
        self.metres_per_pixel = scale;
        self.clamp_center();
    }

    /// Retain the view center when the ImGui panel or framebuffer is resized.
    pub fn resize(&mut self, canvas: Rect) -> io::Result<()> {
        let limit = fit(self.world, canvas);
        if !limit.is_finite() || limit <= 0.0 {
            return Err(io::Error::other("invalid resized map canvas"));
        }
        self.canvas = canvas;
        self.metres_per_pixel = self.metres_per_pixel.min(limit);
        self.clamp_center();
        Ok(())
    }

    /// Clip one real projected map segment before pushing it to the ImGui draw list.
    pub fn segment(self, original: [Point; 2]) -> Option<[Point; 2]> {
        let (a, b) = (self.pixel_at(original[0]), self.pixel_at(original[1]));
        if !a.into_iter().chain(b).all(f64::is_finite) || a == b {
            return None;
        }
        let mut interval = [0.0_f64, 1.0_f64];
        for axis in 0..2 {
            let delta = b[axis] - a[axis];
            if delta == 0.0 {
                if !(self.canvas.min[axis]..=self.canvas.max[axis]).contains(&a[axis]) {
                    return None;
                }
                continue;
            }
            let near = (self.canvas.min[axis] - a[axis]) / delta;
            let far = (self.canvas.max[axis] - a[axis]) / delta;
            interval[0] = interval[0].max(near.min(far));
            interval[1] = interval[1].min(near.max(far));
        }
        (interval[0] < interval[1]).then(|| {
            interval.map(|parameter| {
                std::array::from_fn(|axis| a[axis] + parameter * (b[axis] - a[axis]))
            })
        })
    }

    fn clamp_center(&mut self) {
        let half = self
            .canvas
            .span()
            .map(|pixels| pixels * self.metres_per_pixel * 0.5);
        for (axis, half) in half.into_iter().enumerate() {
            let low = self.world.min[axis] + half;
            let high = self.world.max[axis] - half;
            self.center[axis] = if low <= high {
                self.center[axis].clamp(low, high)
            } else {
                self.world.middle()[axis]
            };
        }
    }
}

fn fit(world: Rect, canvas: Rect) -> f64 {
    let [width, height] = world.span();
    let [pixels_x, pixels_z] = canvas.span();
    1.08 * (width / pixels_x).max(height / pixels_z)
}
