fn main() {
    println!("cargo:rerun-if-changed=icons/icon.ico");
    println!("cargo:rerun-if-changed=icons/icon-64.rgba");
    println!("cargo:rerun-if-changed=icons/icon.svg");

    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("icons/icon.ico");
        res.set("ProductName", "Oxidite Console");
        res.set("FileDescription", "Oxidite Terminal Gateway Control Panel");
        if let Err(err) = res.compile() {
            println!("cargo:warning=Could not embed Windows PE icon resource: {err}");
        }
    }
}
