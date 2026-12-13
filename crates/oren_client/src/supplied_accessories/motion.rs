//! Start one authored motion on the equipped scene's own animation player.

use super::{Item, Result};
use bevy::{gltf::Gltf, prelude::*};

struct MotionProfile {
    id: &'static str,
    sha256: &'static str,
    clip: &'static str,
}

const TOYTROOPER: &str = "acs_toytrooper";
const TOYTROOPER_SHA: &str = "5701f1fd4cd90b88bab07d052bb2a21815bda5247aa49defbe345a050d6db440";

const PROFILES: &[MotionProfile] = &[
    MotionProfile {
        id: "acs_2bdouble",
        sha256: "f44cd5792bccc826da91c276d354bb7bc6f42647d719c7adb60667d42abb296f",
        clip: "acs_2bdouble",
    },
    MotionProfile {
        id: "acs_2bsword",
        sha256: "281b5d0316ef82bf725807ccd6b416982d53b49e97ed19420148c426a936e9e0",
        clip: "acs_2bsword",
    },
    MotionProfile {
        id: "acs_2bvirtuous",
        sha256: "7fb5e5b10445732fd9797d18bcaaee3c502eddb67a6c2519319b32ab2a9ddcc9",
        clip: "acs_2bvirtuous",
    },
    MotionProfile {
        id: "acs_airplane",
        sha256: "1fd00fecdb46734d5690ec1b3f71d55ac4a2a4344631034fea26b389face035f",
        clip: "acs_airplane",
    },
    MotionProfile {
        id: "acs_babyyeti",
        sha256: "1b086a69ed82d0d998fb1ec5474f486af2b8099f4aab61caf1fe8691328fc784",
        clip: "acs_babyyeti",
    },
    MotionProfile {
        id: "acs_bats",
        sha256: "6e85c46668e9ccd6e74419ad6b7b895cb0d0434825e3dceab3d4f72114f783bf",
        clip: "acs_bats",
    },
    MotionProfile {
        id: "acs_bphwbat",
        sha256: "339d25f3b9a0ba4014d7806dcc100a75a60801121b7544c8a5b654f6052dd0e0",
        clip: "acs_bphwbat",
    },
    MotionProfile {
        id: "acs_bpsnowman",
        sha256: "0516723abc8a1a4883e415e0a75703155c16c10bc0d9c37a1d9d5a89ea6ed93f",
        clip: "acs_bpsnowman",
    },
    MotionProfile {
        id: "acs_butterfly",
        sha256: "6bcf64a152876120801431579637a3349dac364cc8b3ea6d8a2460668153e226",
        clip: "acs_butterfly",
    },
    MotionProfile {
        id: "acs_candel",
        sha256: "db0b5b2cd73c33d09335798ab5b16d2e14e7b609e97e10c30776deac231460cc",
        clip: "acs_candel",
    },
    MotionProfile {
        id: "acs_candies",
        sha256: "dad16f75d25cbdc594b158e5e179cc84bf85d6dbbf2fe04664d33a6e75f9148c",
        clip: "acs_candies",
    },
    MotionProfile {
        id: "acs_carriedaway",
        sha256: "37ddfe5f14572f125e50e6eb4c56140f71038de3ca34bb3c6da3d660731be1a6",
        clip: "acs_carriedaway",
    },
    MotionProfile {
        id: "acs_catsims",
        sha256: "f62950e5c88fcc33f68c8d3ce00946bbc8d7482991342b8408e23f7bdf89dc9f",
        clip: "acs_catsims",
    },
    MotionProfile {
        id: "acs_dark_wings",
        sha256: "b69a1254b4a805d95fe015dd818c435d70d0b72cc41a2a9a66bade3338a503b8",
        clip: "acs_dark_wings",
    },
    MotionProfile {
        id: "acs_ekzo_wings",
        sha256: "f925bb733dd72240be5e035b36b8b30112b5b068ce31c5e08b39a89ec099482f",
        clip: "acs_ekzo_wings",
    },
    MotionProfile {
        id: "acs_electra",
        sha256: "4ed59c3cf13df7e95b89db99654a04e2fa2dd2aadcce2b0fbc870f1b6fba0b3a",
        clip: "acs_electra",
    },
    MotionProfile {
        id: "acs_eye",
        sha256: "19d16f77b6beb45bc6cf30fb4203c29c3949bd49c97ab01291d525fb64c9e4ed",
        clip: "acs_eye",
    },
    MotionProfile {
        id: "acs_fallenwings",
        sha256: "2fd687fa9482de78383e7e77caa21b6457f8d4d726f3092d167d203b7f646dcd",
        clip: "acs_fallenwings",
    },
    MotionProfile {
        id: "acs_fire_wings",
        sha256: "144e2786018d999631b016a17adbf72670b0c568083139060336fa98bac25f52",
        clip: "acs_fire_wings",
    },
    MotionProfile {
        id: "acs_flyingeye",
        sha256: "f921e335a92ad8be0e76e8f6a79857fb2323301ee515d518103a8c165d3a3467",
        clip: "acs_flyingeye",
    },
    MotionProfile {
        id: "acs_flykitty",
        sha256: "7ae01e043f689c85bccc00e2244ea2b973015f79ae99b8bddf08d5e9e555de45",
        clip: "acs_flykitty",
    },
    MotionProfile {
        id: "acs_ghost",
        sha256: "19918be8470b24ff61abcaa123ddc21a64b3915340944944ff41f2da55f8f53c",
        clip: "acs_ghost",
    },
    MotionProfile {
        id: "acs_ghostman",
        sha256: "b1f20bf317ebf42a24e356fee117d9f6d26592e7f130617ad5aa70205057c0c7",
        clip: "acs_ghostman",
    },
    MotionProfile {
        id: "acs_icecrown",
        sha256: "3315709a2c60d5ac100c89ff5670b7479ae74071a05401c910f0698ab32ae636",
        clip: "acs_icecrown",
    },
    MotionProfile {
        id: "acs_icediadem",
        sha256: "5c4730139f18538a9f9aa2d71f75a8d8ffd763575d489cfde671c81183eb305a",
        clip: "acs_icediadem",
    },
    MotionProfile {
        id: "acs_kunaifan",
        sha256: "8337c21ff06fd37ef086200a3eb06065dd96755721d7ef57d1e7660188e67ac9",
        clip: "acs_kunaifan",
    },
    MotionProfile {
        id: "acs_lotos",
        sha256: "4d65c921cc61058dffd504e2eeac70ba5df684ffd1a9dc91e1ceaadad80b2c0e",
        clip: "acs_lotos",
    },
    MotionProfile {
        id: "acs_mildrone",
        sha256: "5f595d3982d0b7545834fd823e5bfed449792ae13a457fcf1529b6c640322242",
        clip: "acs_mildrone",
    },
    MotionProfile {
        id: "acs_minirobot",
        sha256: "6fea122b53b0231ee4dc37f5e37d30c006adf2ea525a66157d4922ee78c549f0",
        clip: "acs_minirobot",
    },
    MotionProfile {
        id: "acs_monsterbook",
        sha256: "d7f09287d63b91426874604b0a8dca7d36b9a04399919b2c65da05e635730c3d",
        clip: "acs_monsterbook",
    },
    MotionProfile {
        id: "acs_moth",
        sha256: "57bb860337d91eee466822dfba199650e01a02429142eacadc1d1b3f021f7894",
        clip: "acs_moth",
    },
    MotionProfile {
        id: "acs_neuron",
        sha256: "b1bfd9a3ce27451213af4c0bd5457efbd154db6f59d0235424c28d9dd97d9bd5",
        clip: "acs_neuron",
    },
    MotionProfile {
        id: "acs_nevaliashka",
        sha256: "2e096c1501a4a920cc9c9bb7f728b2f71d583a883f980440099e3fb7e26b4629",
        clip: "acs_nevaliashka",
    },
    MotionProfile {
        id: "acs_noface",
        sha256: "74a90ea741b4630497dfa5066739e08483b2a08dd378c65ef8d8009586eb2bab",
        clip: "acs_noface",
    },
    MotionProfile {
        id: "acs_nyangels",
        sha256: "3ec6414061fccd0395d01aacbc1c24ecdd588ce77a73a98678b9f319f35d6fca",
        clip: "acs_nyangels",
    },
    MotionProfile {
        id: "acs_nyheadph",
        sha256: "b438ee03bed9a0eb46d1611fa51e62726cb0782b69668e41dd642e0f155ee18d",
        clip: "acs_nyheadph",
    },
    MotionProfile {
        id: "acs_octopus",
        sha256: "1ff5880bfa92e33856df2a85b915e954f4b742cac8c1f0b86db40562ac097a00",
        clip: "acs_octopus",
    },
    MotionProfile {
        id: "acs_oculus",
        sha256: "fbd7c208692d44054f4036fdad8c92721c0c87763b5b14740c536d54dee3d1e7",
        clip: "acs_oculus",
    },
    MotionProfile {
        id: "acs_olaf",
        sha256: "2b397ae5eb0130128984db09d4462ca4d0ce2c1293f08ff8200870b252183a03",
        clip: "acs_olaf",
    },
    MotionProfile {
        id: "acs_pumpkinhead",
        sha256: "512af1a724f19b8b86caf3cdc9fd41f6e89bd7b1ca7c66118d658ce0cb326b56",
        clip: "acs_pumpkinhead",
    },
    MotionProfile {
        id: "acs_pumpkins",
        sha256: "e06fc1b692bed85c8939b60d994e3bd236bf3d643c786c36df839d08a003d853",
        clip: "acs_pumpkins",
    },
    MotionProfile {
        id: "acs_reaper",
        sha256: "272043cbf3d9956479580a94fbf5e166f154993e484e52aaef59cc7644dc0cff",
        clip: "acs_reaper",
    },
    MotionProfile {
        id: "acs_redrobot",
        sha256: "e2b7634d75a3a9e9f93d7988f1107487c856b10b931de909628fd9cc52ce2a89",
        clip: "acs_redrobot",
    },
    MotionProfile {
        id: "acs_robotkitty",
        sha256: "9ef14bc71121c9fa752f77e959afef3775ac4f30f8014b5aef8ad7522aefdc38",
        clip: "acs_robotkitty",
    },
    MotionProfile {
        id: "acs_santa",
        sha256: "465c74512116f3918a83ec81bd622aacca2d98d1e80e915be1241cc819cc8ad1",
        clip: "acs_santa",
    },
    MotionProfile {
        id: "acs_shuriken",
        sha256: "ac7f2971da94beda18ac020af8dfb2f851d71c459c43db65bb40e76ffb151b14",
        clip: "acs_shuriken",
    },
    MotionProfile {
        id: "acs_skulldemon",
        sha256: "0f023d084bccfd18d9893fb98b1b1782c61de0d387ae56300649e453f7039f2a",
        clip: "acs_skulldemon",
    },
    MotionProfile {
        id: "acs_snitch",
        sha256: "73f1d637c0dcb16cfdb28fdfbc99988dadb696dbc34dee8321c796134a4cee8c",
        clip: "acs_snitch",
    },
    MotionProfile {
        id: "acs_sovietstar",
        sha256: "0499fd180af63f6e8e50ed35000749ad63dfdcfb8a516b64458ec5d6db2900e8",
        clip: "acs_sovietstar",
    },
    MotionProfile {
        id: "acs_spydrone",
        sha256: "54b1d3e3d8d6f7287814b7c72377cc7a822d4258ac47d0591fcf0c7384984c2a",
        clip: "acs_spydrone",
    },
    MotionProfile {
        id: "acs_thing",
        sha256: "5031e1caf6193282008af08f6732b41ff5b1465a5bea50954528624900c5f9a2",
        clip: "acs_thing",
    },
    MotionProfile {
        id: "acs_timeturner",
        sha256: "c27768e448fcb9633a0b3da8f0febeacd91f5bb77792ba5f9502a8ae17a99aaf",
        clip: "acs_timeturner",
    },
    MotionProfile {
        id: "acs_tramplin",
        sha256: "f9db1b6e28ab13de09c5760704e776014b59dea8727945e9ec907c3041c39ec3",
        clip: "acs_tramplin",
    },
    MotionProfile {
        id: "acs_voronka",
        sha256: "6fe0d5e1864769a135687c8c5ffeda75702dc5c53632ac4b04c0f8055611965d",
        clip: "acs_voronka",
    },
    MotionProfile {
        id: "acs_wheatley",
        sha256: "3420efbb4d28c44c3ea1746a43c0e805f0a008ee223b5b9a600f8f69f5428349",
        clip: "acs_wheatley",
    },
    MotionProfile {
        id: TOYTROOPER,
        sha256: TOYTROOPER_SHA,
        clip: TOYTROOPER,
    },
    MotionProfile {
        id: "acs_wing_black",
        sha256: "23931282d9358c408fe7877856722810de45da49e0760ed5eed535079ed9df32",
        clip: "acs_wing_black",
    },
    MotionProfile {
        id: "acs_wing_blue",
        sha256: "f988c57c0dd78895816ba6010562b52f533eea52741716ce7f7a4da0edab6b99",
        clip: "acs_wing_blue",
    },
    MotionProfile {
        id: "acs_wing_red",
        sha256: "e75e52aa6b72b02b72a2b64791bf53e89f5771c2407b6a93a355122de1b7686e",
        clip: "acs_wing_red",
    },
    MotionProfile {
        id: "acs_wing_violet",
        sha256: "f4f02a50fdb6846c9184d7e2590c4d66f72c609e681194c74d1053287e48f694",
        clip: "acs_wing_violet",
    },
    MotionProfile {
        id: "acs_wing_white",
        sha256: "38f09eed388239663f187ac115719bf7fff5f0a6b16e99e01b5b26ab340e6ad8",
        clip: "acs_wing_white",
    },
    MotionProfile {
        id: "acs_wings_black",
        sha256: "f1f7fbc3846f397b4e7531afbd0efe895b3f27f997081ebc5caf67c236626c4e",
        clip: "acs_wings_black",
    },
    MotionProfile {
        id: "acs_wings_blue",
        sha256: "1d3e80b3682c272a92e96eb00f97d8dfeb3b2ebf122be57a47041ae0c681480f",
        clip: "acs_wings_blue",
    },
    MotionProfile {
        id: "acs_wings_white",
        sha256: "f88a67ef3d182c515dcfc0030d204987f6615535368feb45210419a793bcec64",
        clip: "acs_wings_white",
    },
    MotionProfile {
        id: "acs_zero",
        sha256: "1f15c82e8fc41a38878611d1e484bc8175ef5c328fe4e77f8bfc387362716a87",
        clip: "acs_zero",
    },
    MotionProfile {
        id: "fairy_wings",
        sha256: "98069ccbf12af6a534c4d2df5bf6c1a4bc75375ea7861497539eb53a5e0737c3",
        clip: "fairy_wings",
    },
];

fn original_profile(item: &Item) -> Result<Option<&'static MotionProfile>> {
    let profile = PROFILES
        .iter()
        .find(|profile| profile.id == item.id && profile.sha256 == item.sha256);
    if item.id == TOYTROOPER && profile.is_none() {
        return Err("Исходное движение acs_toytrooper не прошло проверку SHA-256".into());
    }
    Ok(profile)
}

pub(super) fn start(
    world: &mut World,
    root: Entity,
    asset: &Handle<Gltf>,
    item: &Item,
) -> Result<bool> {
    let Some(profile) = original_profile(item)? else {
        return Ok(true);
    };
    let Some(gltf) = world.resource::<Assets<Gltf>>().get(asset) else {
        return Ok(false);
    };
    let handle = gltf
        .named_animations
        .get(profile.clip)
        .ok_or("В проверенном аксессуаре нет исходного движения")?
        .clone();
    let Some(clip) = world.resource::<Assets<AnimationClip>>().get(&handle) else {
        return Ok(false);
    };
    if !clip.duration().is_finite() || clip.duration() <= 0.0 {
        return Err("У исходного движения аксессуара неверная длительность".into());
    }
    let player = scene_player(world, root, profile.id)?;
    super::wing::bind_targets(world, root, player, item)?;
    let (graph, node) = AnimationGraph::from_clip(handle);
    let graph = world.resource_mut::<Assets<AnimationGraph>>().add(graph);
    let mut player = world.entity_mut(player);
    player
        .get_mut::<AnimationPlayer>()
        .ok_or("Проигрыватель аксессуара исчез")?
        .play(node)
        .repeat();
    player.insert(AnimationGraphHandle(graph));
    Ok(true)
}

pub(super) fn scene_player(world: &World, root: Entity, name: &str) -> Result<Entity> {
    let mut players = Vec::new();
    let mut pending = vec![root];
    let mut remaining = 256usize;
    while let Some(entity) = pending.pop() {
        remaining = remaining
            .checked_sub(1)
            .ok_or("Превышен размер дерева подвижного аксессуара")?;
        if let Some(children) = world.get::<Children>(entity) {
            pending.extend(children.iter());
        }
        if world.get::<AnimationPlayer>(entity).is_some() {
            players.push(entity);
        }
    }
    let [player] = players.as_slice() else {
        return Err("В сцене аксессуара ожидается один исходный проигрыватель".into());
    };
    if *player == root
        || world
            .get::<Name>(*player)
            .is_none_or(|node| node.as_str() != name)
    {
        return Err("Проигрыватель аксессуара привязан к другому узлу".into());
    }
    Ok(*player)
}
