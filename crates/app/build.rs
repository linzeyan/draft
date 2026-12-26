fn main() {
    println!("cargo:rerun-if-changed=icon/draft.ico");
    #[cfg(windows)]
    windows_icon();
}

#[cfg(windows)]
fn windows_icon() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let icon = format!("{}/icon/draft.ico", env!("CARGO_MANIFEST_DIR")).replace('\\', "/");
    let rc = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("draft.rc");
    std::fs::write(&rc, format!("1 ICON \"{icon}\"\n")).expect("write draft.rc");
    embed_resource::compile(&rc, embed_resource::NONE)
        .manifest_required()
        .expect("embed the Windows icon");
}
