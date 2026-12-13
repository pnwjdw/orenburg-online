//! Verified files for the libraries of original authored movements.

/// Path of the JSON rig, names and seek table in the packaged asset directory.
pub const INDEX_PATH: &str = "characters/supplied/hassle/index.json";
/// Path of the single packed file containing the original motion samples.
pub const DATA_PATH: &str = "characters/supplied/hassle/frames.bin";
/// SHA-256 of the complete seek table.
pub const INDEX_SHA: &str = "e98bbc69acc070ef3757403ba46ef40691859f271934df4a1fe4a00d44ab8a26";
/// SHA-256 of all packed frames in the order of the seek table.
pub const DATA_SHA: &str = "b50c5bbba66e969fb82950b2ede71914d044e51a4e211996b91b1e41ff27fae0";
/// SHA-256 of the original cooked Ped_Skeleton source file.
pub const SKELETON_SHA: &str = "e2ecbacd93ddcf574537fa8e2740d2c1952cafe58e4707a1c708521a141d5648";
/// Clip offsets and sample times for the ANP3 motion library.
pub const IFP_INDEX_PATH: &str = "characters/supplied/ifp/index.json";
/// One stream of source ANP3 keys without duplicated animation data across skins.
pub const IFP_DATA_PATH: &str = "characters/supplied/ifp/keys.bin";
/// SHA-256 of the ANP3 manifest and both checked rig transforms.
pub const IFP_INDEX_SHA: &str = "da191f05932d56547229332db66d4ef7ac53e6547eb03aae337550f217c4b70a";
/// SHA-256 of the complete packed ANP3 keys.
pub const IFP_DATA_SHA: &str = "c585819c91666d450a922f418b9a81267a284ccd889dab3a1b4cc3867f1f7fcb";
