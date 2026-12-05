fn main() {
    println!("cargo:rerun-if-changed=branding/app.ico");
    winresource::WindowsResource::new()
        .set_icon("branding/app.ico")
        .set("ProductName", "Puirkle CD Burner")
        .set("CompanyName", "Puirkle")
        .set("LegalCopyright", "© 2026 Puirkle")
        .set("FileDescription", "Puirkle CD Burner")
        .compile()
        .expect("embedding the icon failed (needs rc.exe from the Windows SDK)");
}
