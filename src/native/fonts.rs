use eframe::egui::{Context, FontData, FontDefinitions, FontFamily};
use std::{fs, path::PathBuf, sync::LazyLock};

static FONTS: LazyLock<FontDefinitions> = LazyLock::new(|| {
    let mut fonts = FontDefinitions::default();
    let directory =
        PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| "C:/Windows".into()))
            .join("Fonts");
    for face in ["segoeui.ttf", "seguisym.ttf", "seguiemj.ttf", "arial.ttf"] {
        if let Ok(data) = fs::read(directory.join(face)) {
            fonts
                .font_data
                .insert(face.into(), FontData::from_owned(data).into());
            for family in [FontFamily::Proportional, FontFamily::Monospace] {
                fonts.families.entry(family).or_default().push(face.into());
            }
        }
    }
    fonts
});
pub fn install(ctx: &Context) {
    ctx.set_fonts(FONTS.clone());
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_have_glyphs_in_both_families() {
        use eframe::egui::*;
        let ctx = Context::default();
        super::install(&ctx);
        let _ = ctx.run(Default::default(), |ctx| {
            ctx.fonts(|f| {
                for font in [FontId::proportional(17.), FontId::monospace(17.)] {
                    for c in ['\u{046a}', '\u{0466}'] {
                        assert!(f.has_glyph(&font, c));
                    }
                }
            })
        });
    }
}
