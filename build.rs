fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/shutter.ico");
        res.set("ProductName", "Shutter");
        res.set("FileDescription", "Fast Native Windows Snipping Tool");
        res.compile().expect("failed to compile Windows resources");
    }
}
