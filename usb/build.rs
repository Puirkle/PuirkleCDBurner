fn main() {
    println!("cargo:rerun-if-changed=../branding/usb-app.ico");
    winresource::WindowsResource::new()
        .set_icon("../branding/usb-app.ico")
        .set("ProductName", "Puirkle USB Music")
        .set("CompanyName", "Puirkle")
        .set("LegalCopyright", "© 2026 Puirkle")
        .set("FileDescription", "Puirkle USB Music")
        .compile()
        .expect("embedding the icon failed (needs rc.exe from the Windows SDK)");
}
