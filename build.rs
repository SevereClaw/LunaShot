fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/icon.ico")
        .set("ProductName", "Lunashot")
        .set("FileDescription", "Lunashot");
    if let Err(e) = res.compile() {
        println!("cargo:warning=иконка не встроена: {e}");
    }
}
