fn main() {
    #[cfg(windows)]
    {
        let mut res = winres::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "HaulPack");
        res.set(
            "FileDescription",
            "HaulPack — ETS2 Modpack & Load Order Manager",
        );
        let _ = res.compile();
    }
}
