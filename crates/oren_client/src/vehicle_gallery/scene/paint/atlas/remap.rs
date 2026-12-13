//! Original fleet paint atlases. Keep authored markings outside the paint mask.

mod bandito_paint;
mod quadwinter_marks;
mod securica_paint;
mod sherp_paint;
mod swatvan_paint;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::vehicle_gallery) enum Stock {
    FireTruck,
    Regina,
    NewsVan,
    Police,
    RefuseTruck,
    AzlKart,
    PorKart,
    SkylineLivery,
    FlatbedCargo,
    BarracksCab,
    LadderTruckCab,
    MunicipalTruckCab,
    PatriotBody,
    CamperSides,
    PoliceArmor,
    WinterQuadCowl,
    ArmoredVanBody,
    AmphibiousRearShell,
    SwatArmorSides,
    BanditoShell,
}

impl Stock {
    pub(in crate::vehicle_gallery) fn for_asset(sha: &str) -> Option<Self> {
        Some(match sha {
            "d7daffe07d107005222819ec4bfb9a256e2903aa5182a2940b6a04c1e186ff21" => Self::FireTruck,
            "2251131f208c78aef2dd60242f093ba0ad343878fdb5d5d1b42114b88296c332" => Self::Regina,
            "42058d84d9c45ffcb6117fd2644ca4998673f19df78c382f5342a7dbd2dbab79" => Self::NewsVan,
            "4f3d54dec9d85738667abed3a3ab9d0c6c6235fe359ff38ade090a2c87419ec3" => Self::Police,
            "87dd623971f93c977d6496b738f6dc03d47af1eb45af62845d0c1b08b4451657" => Self::RefuseTruck,
            "60a14236509ea30664f2d85656f6f3a7e086fdd2dd990f45e7fbbcad97b77c19" => Self::AzlKart,
            "4a97fa092f3ffdeb2d2517b4afef11a405129cf10d16dfbc6162d61edeafc97a" => Self::PorKart,
            "0c00f434578d1ff25df5cfc75f8e992321dfbd56989b84e46beac700e889e307" => {
                Self::SkylineLivery
            }
            "44ed72d57ea7b972189f089ff36efe64bb5306888c347ac90c246ff3b676f37b" => {
                Self::FlatbedCargo
            }
            "fe6ddf4b01754fc977ff3da0d96e7eef0c68a7bda598a4e4da9d2e5cc8ef3884" => Self::BarracksCab,
            "69398da52064c9e97fc73e8b79fc7d32b8be97249901fb1a30476e086921880c" => {
                Self::LadderTruckCab
            }
            "1708d0b9f0cdc7af81eeffd80c29123aeff10176a76c2389bbc82adcd176d198" => {
                Self::MunicipalTruckCab
            }
            "dd82a97eb8a912824e2988be129dc7d513247015dbefeeb29deb22ac71bdeffc" => Self::PatriotBody,
            "d78660a929d8b1af8f6511359ab31f88ef1630bc7a466f7d760a23b9dbec40c1" => Self::CamperSides,
            "5b13a5ed590d7eef46d5cde80f02be493c9553e6c9051a9e8a412da31aa96c4c" => Self::PoliceArmor,
            "e7402a1c66063ece40438d15a0a52c0092f40926a729ccbfb65a6e7f79013d3d" => {
                Self::WinterQuadCowl
            }
            "e3bbabf482df550bbfe964dde5c1f261487bb83e88a2c73da06fe23c0026fc49" => {
                Self::ArmoredVanBody
            }
            "26f10bd94db4df951c33c9ee01bcc37f3736d880bf7aa55f79f998858097f2b9" => {
                Self::AmphibiousRearShell
            }
            "a85f1e5dfae3ad4c86bd944510b049f345ab809b4be9a0f5e50eae0d1ede5b85" => {
                Self::SwatArmorSides
            }
            "d313996af2762ae9463122ecfba767bf14ee8dd22f6e1845786ccbfd7fa4da56" => {
                Self::BanditoShell
            }
            _ => return None,
        })
    }

    pub(in crate::vehicle_gallery) fn material(self) -> &'static str {
        match self {
            Self::FireTruck => "MI_kabina_6",
            Self::Regina => "MI_primary_001",
            Self::NewsVan => "MI_chassis_2",
            Self::Police => "MI_chassis_5",
            Self::RefuseTruck => "MI_kabina_4",
            Self::AzlKart => "MI_chassis_2",
            Self::PorKart | Self::SkylineLivery => "MI_chassis_1",
            Self::FlatbedCargo => "MI_chassis_kuzov_9",
            Self::BarracksCab => "MI_chassis_painted_0",
            Self::LadderTruckCab => "MI_chassis_3",
            Self::MunicipalTruckCab => "MI_chassis_2",
            Self::PatriotBody => "MI_chassis_9",
            Self::CamperSides => "bbcamp_body",
            Self::PoliceArmor => "MI_wheel_1",
            Self::WinterQuadCowl => "chassis",
            Self::ArmoredVanBody => "MI_chassis_6",
            Self::AmphibiousRearShell | Self::SwatArmorSides => "MI_chassis_0",
            Self::BanditoShell => "MI_chassis_4",
        }
    }

    pub(super) fn width(self) -> usize {
        match self {
            Self::Regina => 64,
            Self::FireTruck | Self::FlatbedCargo => 512,
            Self::NewsVan
            | Self::Police
            | Self::RefuseTruck
            | Self::AzlKart
            | Self::BarracksCab
            | Self::LadderTruckCab
            | Self::MunicipalTruckCab
            | Self::AmphibiousRearShell
            | Self::BanditoShell => 1024,
            Self::PorKart
            | Self::SkylineLivery
            | Self::PatriotBody
            | Self::CamperSides
            | Self::PoliceArmor
            | Self::WinterQuadCowl
            | Self::ArmoredVanBody
            | Self::SwatArmorSides => 2048,
        }
    }

    pub(super) fn height(self) -> usize {
        match self {
            Self::SwatArmorSides => 1024,
            _ => self.width(),
        }
    }

    pub(super) fn paint(
        self,
        x: usize,
        y: usize,
        [red, green, blue]: [f32; 3],
        original: impl FnOnce(usize, usize) -> [f32; 3],
    ) -> (f32, f32) {
        let blue_pigment = blue - red.max(green);
        let high = red.max(green).max(blue);
        let low = red.min(green).min(blue);
        let spread = high - low;
        let (coverage, intensity, reference) = match self {
            Self::FireTruck => ((red - green.max(blue) - 18.0) / 92.0, red, 189.0),
            Self::Regina => (1.0, red.max(green).max(blue), 255.0),
            Self::NewsVan => {
                let logo = ((835..938).contains(&x) && (386..480).contains(&y))
                    || ((372..470).contains(&x) && (717..812).contains(&y));
                if logo {
                    return (0.0, 0.0);
                }
                ((blue_pigment - 15.0) / 23.0, blue, 96.0)
            }
            Self::Police => {
                let number = (575..660).contains(&x) && (407..615).contains(&y);
                if number {
                    return (0.0, 0.0);
                }
                ((blue_pigment - 18.0) / 33.0, blue, 140.0)
            }
            Self::RefuseTruck => ((blue_pigment - 22.0) / 78.0, blue, 208.0),
            Self::AzlKart => {
                let handles =
                    (502..522).contains(&y) && ((171..283).contains(&x) || (803..932).contains(&x));
                if handles {
                    return (0.0, 0.0);
                }
                let neutral = (6.0 - spread) / 3.0;
                (
                    (neutral.clamp(0.0, 1.0)) * ((high - 112.0) / 48.0),
                    high,
                    185.0,
                )
            }
            Self::PorKart => {
                let signed_number = ((872..1240).contains(&x) && (419..547).contains(&y))
                    || ((872..1234).contains(&x) && (1471..1592).contains(&y));
                // Isolated near-white texels between the left stripe and edge.
                let stripe_edge = (296..299).contains(&x) && (841..856).contains(&y);
                if signed_number || stripe_edge || spread > 6.0 {
                    return (0.0, 0.0);
                }
                ((low - 241.0) / 14.0, high, 255.0)
            }
            Self::SkylineLivery => {
                // The grey metal is the main tint. Blue sponsor graphics
                // and the darkest trim keep their stored pixels.
                if !(85.0..=154.0).contains(&high) || blue_pigment >= 5.0 {
                    return (0.0, 0.0);
                }
                ((8.0 - spread) / 4.0, high, 118.0)
            }
            Self::BarracksCab => {
                // Matched panel islands in the original body/body_mil pair.
                let cab_top = x < 630 && (3..174).contains(&y);
                let hood = (667..808).contains(&x) && y < 247;
                let cab_sides =
                    x < 664 && (246..346).contains(&y) && !((275..394).contains(&x) && y >= 284);
                let lower_surround = x < 237 && (347..517).contains(&y);
                let lower_plate = x < 139 && (522..621).contains(&y);
                if !(cab_top || hood || cab_sides || lower_surround || lower_plate)
                    || (red - green).abs() > 13.0
                {
                    return (0.0, 0.0);
                }
                let pigment = ((red.min(green) - blue - 7.0) / 12.0).clamp(0.0, 1.0);
                (pigment * (high - 53.0) / 13.0, high, 75.0)
            }
            Self::LadderTruckCab => {
                // The red door numbers share the cab's red pigment.
                let number =
                    (497..553).contains(&x) && ((147..221).contains(&y) || (804..876).contains(&y));
                if number {
                    return (0.0, 0.0);
                }
                let red_pigment = ((red - green.max(blue) - 18.0) / 70.0).clamp(0.0, 1.0);
                (red_pigment * (red - 50.0) / 25.0, red, 189.0)
            }
            Self::MunicipalTruckCab => {
                // The two green recycling badges have blended blue edges.
                let badge_edge = ((359..441).contains(&x) && (75..172).contains(&y))
                    || ((368..451).contains(&x) && (856..952).contains(&y));
                let blue_coverage = if badge_edge {
                    (blue_pigment - 84.0) / 8.0
                } else {
                    (blue_pigment - 22.0) / 65.0
                };
                let lightness = ((blue - 50.0) / 35.0).clamp(0.0, 1.0);
                (blue_coverage.clamp(0.0, 1.0) * lightness, blue, 204.0)
            }
            Self::PatriotBody => {
                // The pinned olive shell is separate from the detached hardware
                // around the top of the atlas. Keep the central vent assembly.
                let main_shell = (442..1364).contains(&x) && (380..1658).contains(&y);
                let front_shell = (1312..1848).contains(&x) && (625..1644).contains(&y);
                let end_shell = (82..447).contains(&x) && (485..1565).contains(&y);
                let lower_cover = (1321..1748).contains(&x) && y >= 1680;
                let vent = x.abs_diff(857).pow(2) + y.abs_diff(1025).pow(2) <= 175_usize.pow(2);
                if !(main_shell || front_shell || end_shell || lower_cover)
                    || vent
                    || high > 100.0
                    || (!end_shell && (red - green).abs() > 12.0)
                {
                    return (0.0, 0.0);
                }
                // The rear doors share reflected UV charts. The right leaf
                // has baked shade, so its left counterpart identifies the
                // pigment while the original right texel sets the lightness.
                let rear_shade = end_shell && y >= 1310;
                let [pr, pg, pb] = if rear_shade {
                    original(x, 2047 - y)
                } else {
                    [red, green, blue]
                };
                let pigment_high = pr.max(pg).max(pb);
                let rear_leaf = end_shell && (y < 738 || rear_shade);
                let (floor, range) = if rear_leaf { (5.0, 5.0) } else { (7.0, 8.0) };
                let olive = ((pr.min(pg) - pb - floor) / range).clamp(0.0, 1.0);
                let light = ((pigment_high - 52.0) / 13.0).clamp(0.0, 1.0);
                (olive * light, high, 82.0)
            }
            Self::CamperSides => {
                if !camper_side_islands(x, y)
                    || high > 231.0
                    || (red - green).abs() > 10.0
                    || (green - blue).abs() > 28.0
                    || blue > green + 7.0
                {
                    return (0.0, 0.0);
                }
                ((high - 105.0) / 35.0, high, 215.0)
            }
            Self::PoliceArmor => {
                // Four wheel discs and the hull share this material. These
                // islands are the indexed armour plates, separate from all
                // four wheels and the shared fastener chart at the top left.
                let central_plate = (500..1501).contains(&x) && (780..1995).contains(&y);
                let end_plate = (1515..1918).contains(&x) && (1151..1617).contains(&y);
                let bonnet_plate = (1551..1915).contains(&x) && (1777..2043).contains(&y);
                let central_fixture =
                    x.abs_diff(949).pow(2) + y.abs_diff(1378).pow(2) < 97_usize.pow(2);
                let bonnet_grille = (1619..1864).contains(&x) && (1817..1932).contains(&y);
                if !(central_plate || end_plate || bonnet_plate)
                    || central_fixture
                    || bonnet_grille
                    || high > 107.0
                    || (red - green).abs() > 11.0
                {
                    return (0.0, 0.0);
                }
                let olive = ((red.min(green) - blue - 5.0) / 10.0).clamp(0.0, 1.0);
                let body_tone = ((high - 32.0) / 17.0).clamp(0.0, 1.0);
                (olive * body_tone, high, 82.0)
            }
            Self::AmphibiousRearShell => (f32::from(sherp_paint::contains(x, y)), high, 46.0),
            Self::BanditoShell => {
                let (enamel, intensity) = bandito_paint::pigment(x, y, [red, green, blue]);
                (enamel, intensity, 105.0)
            }
            Self::SwatArmorSides => (
                swatvan_paint::coverage(x, y, [red, green, blue]),
                red.max(green),
                152.0,
            ),
            Self::ArmoredVanBody => (
                f32::from(low == 255.0 && securica_paint::contains(x, y)),
                255.0,
                255.0,
            ),
            Self::WinterQuadCowl => {
                let front = x < 855 && y < 324;
                let centre = (800..1247).contains(&x) && y < 491;
                let fairing = (1188..1410).contains(&x) && (248..550).contains(&y);
                if !(front || centre || fairing)
                    || quadwinter_marks::protected(x, y)
                    || (green - blue).abs() > 30.0
                {
                    return (0.0, 0.0);
                }
                let red_enamel = ((red - green.max(blue) - 38.0) / 57.0).clamp(0.0, 1.0);
                let lightness = ((red - 68.0) / 32.0).clamp(0.0, 1.0);
                (red_enamel * lightness, red, 223.0)
            }

            Self::FlatbedCargo => {
                // The source puts the load bed finish in its own olive map.
                // Preserve the separate cab, labels, and worn neutral flecks.
                if high > 100.0 || (red - green).abs() > 14.0 {
                    return (0.0, 0.0);
                }
                ((red.min(green) - blue - 6.0) / 10.0, high, 57.0)
            }
        };
        (
            coverage.clamp(0.0, 1.0),
            (intensity / reference).min(1.0) * 255.0,
        )
    }
}

fn camper_side_islands(x: usize, y: usize) -> bool {
    let left_wall = (1142..1590).contains(&y)
        && (234_usize
            .saturating_sub(y.saturating_sub(1137) * 13 / 20)
            .max(42)..1587)
            .contains(&x);
    let right_wall = (1590..2046).contains(&y)
        && (4..(1352 + y.saturating_sub(1590) * 33 / 50).min(1545)).contains(&x);
    if !(left_wall || right_wall) {
        return false;
    }
    // Four exterior stripes include their worn edges and the same door
    // stripes. Leave the interior door panel and the cabinet charts stock.
    if [(1168, 1209), (1421, 1484), (1625, 1665), (1870, 1938)]
        .into_iter()
        .any(|(start, end)| (start..end).contains(&y))
    {
        return false;
    }
    // Separate trim and mechanical islands sit in the unused space next to
    // windows and wheel cutouts. Each exclusion includes filtering space.
    ![
        (24, 87, 1568, 1591),
        (1557, 1588, 1481, 1590),
        (91, 350, 1689, 1761),
        (594, 713, 1976, 2048),
        (1127, 1288, 1951, 2034),
        (1366, 1456, 1975, 2048),
        (1469, 1476, 1753, 1762),
        (1437, 1554, 2024, 2047),
        (95, 104, 1575, 1584),
        (1291, 1388, 1586, 1602),
        (992, 1043, 2018, 2048),
    ]
    .into_iter()
    .any(|(x0, x1, y0, y1)| (x0..x1).contains(&x) && (y0..y1).contains(&y))
}
