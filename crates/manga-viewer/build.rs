fn main() {
    #[cfg(target_os = "windows")]
    {
        println!("cargo:rerun-if-changed=app.rc");
        println!("cargo:rerun-if-changed=icons/icon.ico");
        let _ = embed_resource::compile("app.rc", embed_resource::NONE);
    }
}
