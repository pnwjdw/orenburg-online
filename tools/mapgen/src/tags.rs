//! Map dimensions derived from OSM tags, with the game's documented defaults.

/// Source tags on the feature.
pub type Tags<'a> = &'a [(&'a str, &'a str)];

/// OSM building dimensions in metres relative to ground level.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BuildingHeight {
    /// Highest visible surface, including the roof.
    pub top: f64,
    /// Clearance below the visible surface.
    pub bottom: f64,
    /// True when the source provides the full height directly.
    pub tagged: bool,
}

/// Determine total height and clearance for one OSM building.
pub fn building_height(tags: Tags<'_>) -> BuildingHeight {
    let explicit = tag(tags, "height").and_then(metres);
    let roof = tag(tags, "roof:height").and_then(metres);
    let top = explicit.unwrap_or_else(|| {
        if let Some(levels) = tag(tags, "building:levels").and_then(positive) {
            return levels * 3.0 + roof.unwrap_or(0.6);
        }
        match tag(tags, "building").unwrap_or("yes") {
            "apartments" => 15.0 + roof.unwrap_or(0.6),
            "house" | "detached" => 3.0 + roof.unwrap_or(1.2),
            "garage" | "garages" => 2.7,
            "industrial" | "warehouse" => 8.0,
            "retail" | "commercial" => 4.5,
            _ => 6.0 + roof.unwrap_or(0.6),
        }
    });
    let bottom = tag(tags, "min_height")
        .and_then(metres)
        .or_else(|| {
            tag(tags, "building:min_level")
                .and_then(positive)
                .map(|value| value * 3.0)
        })
        .filter(|&bottom| bottom < top)
        .unwrap_or(0.0);
    BuildingHeight {
        top,
        bottom,
        tagged: explicit.is_some(),
    }
}

/// OSM carriageway dimensions. Left and right use the original way direction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoadWidth {
    /// Carriageway or stand-alone path width.
    pub carriageway: f64,
    /// Number of vehicle lanes, zero on stand-alone paths.
    pub lanes: u16,
    /// Built-in sidewalks in metres, left then right.
    pub sidewalks: [f64; 2],
}

/// Determine widths of an existing highway. Urban roads get omitted sidewalks by default.
pub fn road_width(tags: Tags<'_>, urban: bool) -> Option<RoadWidth> {
    let highway = tag(tags, "highway")?;
    let width = tag(tags, "width").and_then(metres);
    if matches!(
        highway,
        "footway" | "path" | "cycleway" | "pedestrian" | "steps" | "bridleway"
    ) {
        return Some(RoadWidth {
            carriageway: width.unwrap_or(2.0),
            lanes: 0,
            sidewalks: [0.0; 2],
        });
    }
    let (default_lanes, lane_width, default_walk) = match highway {
        "motorway" | "trunk" => (4, 3.5, false),
        "primary" => (4, 3.5, urban),
        "secondary" | "tertiary" => (2, 3.5, urban),
        "residential" | "unclassified" => (2, 3.0, urban),
        "service" | "living_street" => (1, 3.0, urban),
        "motorway_link" | "trunk_link" | "primary_link" | "secondary_link" | "tertiary_link" => {
            (1, 3.5, false)
        }
        "track" => (1, 3.0, false),
        "raceway" => (1, 3.5, false),
        _ => return None,
    };
    let lanes = tag(tags, "lanes")
        .and_then(|text| text.parse::<u16>().ok())
        .filter(|&number| number > 0)
        .unwrap_or(default_lanes);
    let common = tag(tags, "sidewalk").unwrap_or("");
    let sidewalks = [
        ("left", "sidewalk:left", "sidewalk:left:width"),
        ("right", "sidewalk:right", "sidewalk:right:width"),
    ]
    .map(|(side, key, width_key)| {
        let enabled = match tag(tags, key) {
            Some("yes") => true,
            Some("no" | "separate") => false,
            _ => match common {
                "yes" | "both" => true,
                "no" | "separate" => false,
                "left" | "right" => common == side,
                _ => default_walk,
            },
        };
        if enabled {
            tag(tags, width_key).and_then(metres).unwrap_or(2.0)
        } else {
            0.0
        }
    });
    Some(RoadWidth {
        carriageway: width.unwrap_or(f64::from(lanes) * lane_width),
        lanes,
        sidewalks,
    })
}

fn tag<'a>(tags: Tags<'a>, key: &str) -> Option<&'a str> {
    tags.iter()
        .find_map(|&(name, value)| (name == key).then_some(value.trim()))
}

fn positive(value: &str) -> Option<f64> {
    let number = value.trim().parse::<f64>().ok()?;
    (number.is_finite() && number > 0.0).then_some(number)
}

pub(crate) fn metres(value: &str) -> Option<f64> {
    if let Some(feet) = value.strip_suffix("ft") {
        return positive(feet).map(|value| value * 0.3048);
    }
    if let Some((feet, inches)) = value.split_once('\'') {
        let feet = feet.trim().parse::<u32>().ok()?;
        let inches = inches.trim().strip_suffix('"')?.trim().parse::<u8>().ok()?;
        return (inches < 12 && (feet > 0 || inches > 0))
            .then_some(f64::from(feet) * 0.3048 + f64::from(inches) * 0.0254);
    }
    positive(value.strip_suffix('m').unwrap_or(value))
}
