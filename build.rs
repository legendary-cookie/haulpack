fn main() {
    #[cfg(windows)]
    {
        let mut res = winres::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "ALL TS Mod Manager");
        res.set(
            "FileDescription",
            "ALL TS Mod Manager — ETS2 & ATS Modpack & Load Order Manager",
        );
        if let Err(e) = res.compile() {
            panic!("Failed to compile Windows icon/version resources: {e}");
        }
    }
}
