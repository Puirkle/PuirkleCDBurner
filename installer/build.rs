use std::path::Path;

fn main() {
    // The installer carries the finished app inside it.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let app = root.join("target").join("release").join("puirkle-cd-burner.exe");
    println!("cargo:rerun-if-changed={}", app.display());
    println!("cargo:rerun-if-changed=../branding/app.ico");
    if !app.is_file() {
        panic!("Build the app first: cargo build --release -p puirkle-cd-burner  (or run build-installer.ps1)");
    }
    println!("cargo:rustc-env=PUIRKLE_APP_EXE={}", app.display());

    winresource::WindowsResource::new()
        .set_icon("../branding/app.ico")
        .set("ProductName", "Puirkle CD Burner")
        .set("CompanyName", "Puirkle")
        .set("LegalCopyright", "© 2026 Puirkle")
        .set("FileDescription", "Puirkle CD Burner Setup")
        // asInvoker: no UAC prompt. Without this, Windows auto-elevates any exe named "Setup".
        .set_manifest(
            r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges>
    <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
  </requestedPrivileges></security></trustInfo>
  <application xmlns="urn:schemas-microsoft-com:asm.v3"><windowsSettings>
    <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
  </windowsSettings></application>
</assembly>"#,
        )
        .compile()
        .expect("embedding the icon failed (needs rc.exe from the Windows SDK)");
}
