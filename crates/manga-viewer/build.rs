fn main() {
    #[cfg(target_os = "windows")]
    {
        println!("cargo:rerun-if-changed=app.rc");
        println!("cargo:rerun-if-changed=icons/icon.ico");
        if let Err(err) = embed_resource::compile("app.rc", embed_resource::NONE).manifest_optional() {
            println!("cargo:warning=Failed to compile Windows resources (app.rc): {err}");
        }
    }
}
