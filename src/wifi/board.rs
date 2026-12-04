// Portrait sizes from the FreeInk SDK board profiles. Firmware targets are
// separate because several boards share a resolution but require different images.
pub(super) fn panel_size(model: &str) -> Option<(u32, u32)> {
    Some(match model {
        "X3" | "xteink_x3" | "xteink_x3_uc8279" => (528, 792),
        "X4" | "xteink_x4" | "xteink_x4_pro" | "xteink_x4_classic" | "sticky"
        | "m5stack_paper_mono" | "metalio_eink4" | "picco" | "onepage" | "murphy_m4"
        | "silkscreen" | "ws397" | "seeed_e1001" => (480, 800),
        "eego_a4" => (552, 768),
        "m5stack_papercolor" => (600, 400),
        "lilygo_t5s3" | "m5paper_v11" | "m5paper_s3" => (540, 960),
        "murphy_m3" => (240, 416),
        _ => return None,
    })
}

pub(super) fn firmware_target(model: &str) -> Option<&'static str> {
    Some(match model {
        "X3" | "X4" | "xteink_x3" | "xteink_x3_uc8279" | "xteink_x4" => "x3-x4",
        "xteink_x4_pro" => "x4pro",
        "xteink_x4_classic" => "x4c",
        "m5stack_paper_mono" => "papermono",
        "sticky" => "sticky",
        "metalio_eink4" => "metalio_eink4",
        "eego_a4" => "eego_a4",
        "picco" => "picco",
        "onepage" => "onepage",
        _ => return None,
    })
}

pub(super) fn remaps_front_buttons(model: &str) -> bool {
    matches!(
        model,
        "X3" | "X4"
            | "xteink_x3"
            | "xteink_x3_uc8279"
            | "xteink_x4"
            | "xteink_x4_classic"
            | "onepage"
    )
}
