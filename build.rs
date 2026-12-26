use image::{
    ExtendedColorType,
    codecs::ico::{IcoEncoder, IcoFrame},
};
use resvg::{tiny_skia, usvg};
use std::{env, fs, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=assets/sonovek.svg");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let logo = usvg::Tree::from_str(include_str!("assets/sonovek.svg"), &Default::default())?;
    let render = |image: &usvg::Tree, width, height| {
        let mut pixels = tiny_skia::Pixmap::new(width, height).unwrap();
        let scale = width as f32 / image.size().width();
        let transform = tiny_skia::Transform::from_scale(scale, scale);
        resvg::render(image, transform, &mut pixels.as_mut());
        pixels.encode_png()
    };
    fs::write(out.join("sonovek.png"), render(&logo, 128, 128)?)?;

    let target_os = env::var("CARGO_CFG_TARGET_OS")?;
    if target_os == "macos" && env::var("PROFILE").as_deref() == Ok("release") {
        println!("cargo:rerun-if-changed=installer/macos-background.svg");
        let background = usvg::Tree::from_str(
            include_str!("installer/macos-background.svg"),
            &Default::default(),
        )?;
        let size = background.size().to_int_size();
        for (scale, suffix) in [(1, ""), (2, "@2x")] {
            fs::write(
                out.join(format!("background{suffix}.png")),
                render(&background, size.width() * scale, size.height() * scale)?,
            )?;
        }
        fs::write(out.join("sonovek-1024.png"), render(&logo, 1024, 1024)?)?;
    }

    if target_os == "windows" {
        println!("cargo:rerun-if-changed=assets/sonovek.rc");
        let mut frames = Vec::new();
        for size in [16, 20, 24, 32, 40, 48, 64, 96, 128, 256] {
            frames.push(IcoFrame::with_encoded(
                render(&logo, size, size)?,
                size,
                size,
                ExtendedColorType::Rgba8,
            )?);
        }
        IcoEncoder::new(fs::File::create(out.join("sonovek.ico"))?).encode_images(&frames)?;
        if env::var("PROFILE").as_deref() == Ok("release") {
            println!("cargo:rerun-if-changed=installer/wizard.svg");
            let wizard =
                usvg::Tree::from_str(include_str!("installer/wizard.svg"), &Default::default())?;
            fs::write(out.join("wizard.png"), render(&wizard, 656, 1256)?)?;
            fs::write(out.join("wizard-small.png"), render(&logo, 256, 256)?)?;
        }
        // dx embeds the icon itself at link time using Dioxus.toml.
        if cfg!(feature = "hot-reload") && env::var_os("CARGO_CFG_DEBUG_ASSERTIONS").is_some() {
            fs::create_dir_all("target")?;
            fs::copy(out.join("sonovek.ico"), "target/sonovek-hmr.ico")?;
            return Ok(());
        }
        let version = env!("CARGO_PKG_VERSION");
        let numbers = format!(
            "{},{},{},0",
            env!("CARGO_PKG_VERSION_MAJOR"),
            env!("CARGO_PKG_VERSION_MINOR"),
            env!("CARGO_PKG_VERSION_PATCH")
        );
        fs::write(
            out.join("version.h"),
            format!("#define SONOVEK_VERSION \"{version}\"\n#define SONOVEK_NUMBERS {numbers}\n"),
        )?;
        embed_resource::compile_for(
            "assets/sonovek.rc",
            ["sonovek"],
            embed_resource::ParamsIncludeDirs([out]),
        )
        .manifest_required()
        .unwrap();
    }
    Ok(())
}
