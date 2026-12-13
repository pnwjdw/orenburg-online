use super::{LandmarkLabel, OSM_SOURCE, brands::Book};
use crate::map_profiles::{GEOM15, GEOM17, GEOM18, GEOM19, GEOM22, GEOM27};
use oren_mapgen::{
    chunks::ChunkId,
    storage::{MapStorage, TileEntry},
};
use std::borrow::Cow;

struct Pin {
    xz: [f64; 2],
    title: Title,
    tile: ChunkId,
    sha256: &'static str,
    bytes: u64,
}

#[derive(Clone, Copy)]
enum Title {
    Place(&'static str),
    Mall(&'static str),
}

impl Pin {
    fn label(&self, brands: &Book) -> LandmarkLabel {
        let (text, style) = match self.title {
            Title::Place(name) => (Cow::Borrowed(name), None),
            Title::Mall(source_name) => brands.mall(None, source_name),
        };
        LandmarkLabel {
            xz: self.xz,
            text,
            style,
        }
    }
}

const PLACES: &[Pin] = &[
    // OSM way 38614091
    Pin {
        xz: [189.908, 1042.589],
        title: Title::Place("Советская улица"),
        tile: ChunkId { x: 0, z: 4 },
        bytes: 347320,
        sha256: "738514df5a4b057883d6489a4fbc19d04c8cec661b542d461c3cefc1943f224f",
    },
    // OSM way 510725704
    Pin {
        xz: [-8.212, 1935.749],
        title: Title::Place("Набережная реки Урал"),
        tile: ChunkId { x: -1, z: 7 },
        bytes: 275602,
        sha256: "0d40c5fa66dc792f275b8638e9dfa97e06a40e2ff6a8113be21cb1471c4ac8d1",
    },
    // OSM way 1229498774
    Pin {
        xz: [493.107, 1865.112],
        title: Title::Place("Мост «Европа-Азия»"),
        tile: ChunkId { x: 1, z: 7 },
        bytes: 165992,
        sha256: "969237e755411765d5dbd628a27d040c843abb2ea8e603d91f473c4b45a5f435",
    },
    // OSM node 1208912342
    Pin {
        xz: [435.682, 1707.565],
        title: Title::Place("Памятник В. П. Чкалову"),
        tile: ChunkId { x: 1, z: 6 },
        bytes: 299718,
        sha256: "6bd6c68d6e07bffdc0a4a3583f85e8ffefaf1164f5a1493bffbd4a71144ba5cc",
    },
    // OSM node 5898643339
    Pin {
        xz: [-481.914, -152.643],
        title: Title::Place("Караван-Сарай"),
        tile: ChunkId { x: -2, z: -1 },
        bytes: 383270,
        sha256: "734c0dc00e91637971fdcddbcab66baafc541bada5b0440d6c5c607912d0db60",
    },
    // Area-weighted centroid of OSM ways 43838192, 43838251 and 100504582.
    // These address-matched footprints anchor the complex label.
    Pin {
        xz: [5.103, 797.834],
        title: Title::Place("Гостиный двор"),
        tile: ChunkId { x: 0, z: 3 },
        bytes: 327_994,
        sha256: "85a164dea7909ba082d69173fddd8b014aad431294e6bdc4a3dbdbd30ad38a7b",
    },
    // OSM node 7253528829
    Pin {
        xz: [-1750.208, -732.126],
        title: Title::Place("Железнодорожный вокзал Оренбург"),
        tile: ChunkId { x: -7, z: -3 },
        bytes: 384936,
        sha256: "a886f85861c57fed8a21562d6fdf2a7859e802cf5d1253ca436e86d363c8440c",
    },
    // OSM way 43829263
    Pin {
        xz: [1448.486, 411.681],
        title: Title::Place("Никольский кафедральный собор"),
        tile: ChunkId { x: 5, z: 1 },
        bytes: 309294,
        sha256: "169c4afd7c07c42d2a7fc7b652c6496bfa6b0a495bbef8bc31258ca178797b44",
    },
    // OSM node 5894888334
    Pin {
        xz: [-651.511, 995.783],
        title: Title::Place("Мемориал «Салют, Победа!»"),
        tile: ChunkId { x: -3, z: 3 },
        bytes: 310258,
        sha256: "e01141f2a81c6c12b7c2b34ad4d4a18c63b7f4ea433742d9f4ce48b59b91db5a",
    },
    // Centroid of the closed leisure=park ring, OSM way 35153243.
    Pin {
        xz: [-608.632, 1_074.991],
        title: Title::Place("Сад им. Фрунзе"),
        tile: ChunkId { x: -3, z: 4 },
        bytes: 319_238,
        sha256: "c3411d02256ea7cbdcf3c5ed07ff610b749f987382a0237dc117b0f4e7f7e178",
    },
    // OSM way 214617330
    Pin {
        xz: [4682.247, -866.495],
        title: Title::Place("Национальная деревня"),
        tile: ChunkId { x: 18, z: -4 },
        bytes: 306470,
        sha256: "8f64c0ce0ada8638a58f7ee6b15dd92e2d9f1a25da8a77701fc090edba860676",
    },
    // OSM way 111310351
    Pin {
        xz: [560.719, -852.763],
        title: Title::Place("Оренбургский государственный университет"),
        tile: ChunkId { x: 2, z: -4 },
        bytes: 295750,
        sha256: "bcf9cc9cdc647104cf5834abf7bfbeb8dc9f4aa76a2a08ac99a493b1d2ea9285",
    },
    // OSM way 118631224
    Pin {
        xz: [2217.990, -3223.166],
        title: Title::Place("ОГУ · корпус № 8"),
        tile: ChunkId { x: 8, z: -13 },
        bytes: 206334,
        sha256: "5bbf21f8cad5f9aa19bd0de52c5618d3213c24eb82599953e5c149512a840296",
    },
    // OSM way 202815965
    Pin {
        xz: [1825.855, -8908.330],
        title: Title::Place("ОГУ · корпус № 14"),
        tile: ChunkId { x: 7, z: -35 },
        bytes: 183038,
        sha256: "1e4e98c9e5f8ae0a15b4ce2476ab83657ad928a12cd7e76e78cc1040aca1b29a",
    },
    // OSM way 40047232
    Pin {
        xz: [1217.474, -8225.249],
        title: Title::Mall("Мармелад"),
        tile: ChunkId { x: 4, z: -33 },
        bytes: 83452,
        sha256: "229d2af3ccd605ddcc5b32cdab1086b0d2ddfcd8d4314c9b6eb7e420fc9107e6",
    },
    // OSM way 146444989
    Pin {
        xz: [6786.868, -664.049],
        title: Title::Mall("Армада 2"),
        tile: ChunkId { x: 26, z: -3 },
        bytes: 249502,
        sha256: "f08259a90eafc5294a1c48129571465ef4d59c9677bc7fc681c9d71937cc7559",
    },
    // OSM way 105744145
    Pin {
        xz: [5598.760, -4739.621],
        title: Title::Mall("ТРЦ КИТ"),
        tile: ChunkId { x: 21, z: -19 },
        bytes: 515340,
        sha256: "08ef29068d6d5c56d77cb609fa49f34bd8f60acc6b230612bdfbcc789820bff2",
    },
    // OSM way 44560783
    Pin {
        xz: [-576.665, -4553.874],
        title: Title::Mall("Гулливер"),
        tile: ChunkId { x: -3, z: -18 },
        bytes: 270432,
        sha256: "558eaa2a48d16c1c71646db0658e5f7a88b622b3599aa0e3f4723a2c2a5641c4",
    },
    // OSM way 97870078
    Pin {
        xz: [1093.784, -6439.364],
        title: Title::Mall("Степной ТК"),
        tile: ChunkId { x: 4, z: -26 },
        bytes: 224158,
        sha256: "15546341e2bec969a48f84f852bd605142dd2e47dd5dc2771ec6bfce590c4776",
    },
    // OSM way 93400776
    Pin {
        xz: [1002.625, -6298.812],
        title: Title::Mall("ТК Мегаторг"),
        tile: ChunkId { x: 3, z: -25 },
        bytes: 233886,
        sha256: "8f7249e1727cd6abe8f3494a3f02958abaae7bd236f5ad27188dba099d8fce50",
    },
    // OSM relation 13258112
    Pin {
        xz: [870.716, 2671.152],
        title: Title::Place("Зауральная роща"),
        tile: ChunkId { x: 3, z: 10 },
        bytes: 90084,
        sha256: "0191a1c0a9a4aac3d0eda23ddb73e27a80a15ab5f88aa1d35103337829da233e",
    },
];

const SHORE: Pin = Pin {
    xz: [4370., -8832.],
    title: Title::Place("Спуск к воде"),
    tile: ChunkId { x: 17, z: -35 },
    bytes: 76956,
    sha256: "560af1ab2c75363237ebb98db1bba3f7b03ef3782c70450b2060abb8207fd95a",
};

fn pins(index: &str, source: &str) -> &'static [Pin] {
    if matches!(index, GEOM15 | GEOM17 | GEOM18 | GEOM19 | GEOM22 | GEOM27) && source == OSM_SOURCE
    {
        PLACES
    } else {
        &[]
    }
}

fn matches_tile(pin: &Pin, entry: &TileEntry) -> bool {
    entry.id() == pin.tile && entry.sha256 == pin.sha256 && entry.bytes == pin.bytes
}

pub(super) fn extend(map: &MapStorage, labels: &mut Vec<LandmarkLabel>) {
    let index = map.index();
    let selected = pins(map.index_sha256(), &index.source.sha256);
    if selected.is_empty() {
        return;
    }
    let brands = Book::load();
    let shore = (map.index_sha256() == GEOM15).then_some(&SHORE);
    for pin in selected.iter().chain(shore) {
        if index
            .tiles
            .binary_search_by_key(&pin.tile, TileEntry::id)
            .ok()
            .is_some_and(|at| matches_tile(pin, &index.tiles[at]))
            && map.load_tile(pin.tile).is_ok()
        {
            labels.push(pin.label(&brands));
        }
    }
}
