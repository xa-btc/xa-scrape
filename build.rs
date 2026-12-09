fn main() {
    const ICON_PATH: &str = "assets/icons/windows/app.ico";

    println!("cargo:rerun-if-changed={ICON_PATH}");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon(ICON_PATH)
            .set("FileDescription", "XA Scrape")
            .set("ProductName", "XA Scrape")
            .compile_for("desktop")
            .expect("failed to compile XA Scrape Windows resources");
    }
}
