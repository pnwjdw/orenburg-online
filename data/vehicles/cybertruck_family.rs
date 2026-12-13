//! Exact original Cybertruck finishes and the wheels verified on both bodies.

pub(crate) const STOCK_ID: &str = "tesla";
pub(crate) const SEASONAL_ID: &str = "teslany";
pub(crate) const STOCK_SHA: &str =
    "28c99341fc89013dbf130c9806ad5e11838d29ce4f383e85c1cc90f20c74e26e";
pub(crate) const SEASONAL_SHA: &str =
    "08678868319f84fe16b48e563e59116ef0a0954305d92273d8adcf59ca67a20c";
pub(crate) const STOCK_FIT: &str = "dff_c1f6fddb506f6152d8b4181d5d4581c2";
pub(crate) const WHEEL_MOUNT: &str = "mount_wheels";
pub(crate) const REVIEWED_WHEELS: [(&str, &str); 13] = [
    (
        "teslany_wheel_cust10",
        "b7b6f19c56f98b456b339b7819809c40988e3ee848c432a181a37cc2125dbe0d",
    ),
    (
        "teslany_wheel_cust13",
        "9409fe457215e05929801da658285c5fc68a7cf9e1957da55a807159a036393d",
    ),
    (
        "teslany_wheel_cust15",
        "bae516c2d7a4cfd8e4f2d4d97c0fbbb4b0eb9438f8404519ca26526e8991099b",
    ),
    (
        "teslany_wheel_cust16",
        "f605f9577d0a8d9d09431e9a9dc11c1d5596f37de1a309717b3df8886c5aa61f",
    ),
    (
        "teslany_wheel_cust18",
        "e2be7d3d0fed3c2cfa4cde84203816566804f3431da8749cfecdf3b6239f0361",
    ),
    (
        "teslany_wheel_cust23",
        "839bff193d318a9cb5dc0c09ba6f94187278acd4c44f63d4ed0054b6ce99f716",
    ),
    (
        "teslany_wheel_cust24",
        "ea1333bcc730530c2e6fc1d59354f681ee69b37124e4850ed3388b97f6732320",
    ),
    (
        "teslany_wheel_cust26",
        "f015031d17e7d25eaac07b1f6c2ad661c6554c15e68daf151a34bb755f527e00",
    ),
    (
        "teslany_wheel_gn4",
        "f40b43769838f3316b70acc55856586396481eba1eaaa40d80a8a3c1f5f3561d",
    ),
    (
        "teslany_wheel_lr3",
        "74ad0f5e3350ffd8340dfcdec12c24c4f14e4015c45109d6e8b21a04dd1195b8",
    ),
    (
        "teslany_wheel_or1",
        "379e3fad4e0829f76a1d2af3ad85232f602eba0624019183f4cf311c14d39e35",
    ),
    (
        "teslany_wheel_sr3",
        "acac7b6e994d25ca3cf8b228e61798c09199d10ad06e3f1f3ba970950bfdbe53",
    ),
    (
        "teslany_wheel_sr4",
        "1d845e0e1c0a182688df032d6888d1d700bca2770bb4861245a3fa660b3e04cb",
    ),
];

pub(crate) fn is_finish(id: &str, sha: &str) -> bool {
    matches!(
        (id, sha),
        (STOCK_ID, STOCK_SHA) | (SEASONAL_ID, SEASONAL_SHA)
    )
}
