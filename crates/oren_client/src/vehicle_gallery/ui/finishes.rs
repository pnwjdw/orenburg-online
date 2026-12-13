use super::super::manifest::{Vehicle, cybertruck_family as cybertruck};
use oren_vehicles::VehicleId;

const CYBERTRUCK: FamilySpec = FamilySpec {
    name: "Cybertruck",
    labels: ["Штатное", "Новогоднее"],
    stock: (cybertruck::STOCK_ID, cybertruck::STOCK_SHA),
    alternative: (cybertruck::SEASONAL_ID, cybertruck::SEASONAL_SHA),
};

const G63: FamilySpec = FamilySpec {
    name: "Mercedes-AMG G 63",
    labels: ["Стандартный кузов", "Расширенный кузов"],
    stock: (
        "g6319amg",
        "17b4bc2a97fec6fa33306ad2d052d7dd59d0901162609224a0e9c2ec078561c8",
    ),
    alternative: (
        "square",
        "99ebcbe1b6bf47fb4d2b12edeb0862343b047f60c6d688187ead85a1c74bd073",
    ),
};

const RANGE_ROVER: FamilySpec = FamilySpec {
    name: "Range Rover",
    labels: ["Стандартный кузов", "Бронированный кузов"],
    stock: (
        "lrrr460l",
        "a4438fe3254c57f4e483f9f3385b446da64430204093fc9ea1108f7d1374db5c",
    ),
    alternative: (
        "lrrr460larm",
        "3f2acf991b6479a77106beba328e2e6e84f73ef464d77d0d22e9d71b3d9a4fe4",
    ),
};

struct FamilySpec {
    name: &'static str,
    labels: [&'static str; 2],
    stock: (&'static str, &'static str),
    alternative: (&'static str, &'static str),
}

#[derive(Clone, Copy)]
pub(super) struct Family<'a> {
    pub name: &'static str,
    pub labels: [&'static str; 2],
    pub variants: [&'a Vehicle; 2],
}

pub(super) fn groups<'a>(
    get: impl Fn(&VehicleId) -> Option<&'a Vehicle>,
) -> [Option<Family<'a>>; 3] {
    [CYBERTRUCK, G63, RANGE_ROVER].map(|spec| {
        let find = |(id, sha): (&str, &str)| {
            let id = VehicleId::new(id).ok()?;
            get(&id).filter(|vehicle| vehicle.model.sha256 == sha)
        };
        Some(Family {
            name: spec.name,
            labels: spec.labels,
            variants: [find(spec.stock)?, find(spec.alternative)?],
        })
    })
}

pub(super) fn family_of<'a>(
    groups: &[Option<Family<'a>>],
    id: &VehicleId,
) -> Option<(Family<'a>, usize)> {
    groups.iter().flatten().find_map(|family| {
        family
            .variants
            .iter()
            .position(|row| &row.id == id)
            .map(|index| (*family, index))
    })
}

pub(super) fn vehicle_rows<'a>(
    vehicles: &[&'a Vehicle],
    groups: &[Option<Family<'a>>],
    query: &str,
) -> Vec<&'a Vehicle> {
    let matches = |vehicle: &Vehicle| {
        vehicle.id.as_str().contains(query) || vehicle.name.to_lowercase().contains(query)
    };
    vehicles
        .iter()
        .copied()
        .filter(|vehicle| match family_of(groups, &vehicle.id) {
            Some((family, 0)) => {
                family.variants.iter().any(|row| matches(row))
                    || family.name.to_lowercase().contains(query)
                    || family
                        .labels
                        .iter()
                        .any(|label| label.to_lowercase().contains(query))
            }
            Some(_) => false,
            None => matches(vehicle),
        })
        .collect()
}
