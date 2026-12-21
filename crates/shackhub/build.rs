// SPDX-License-Identifier: GPL-3.0-or-later
//! Windows: put the ShackHub icon and version into shackhub.exe.

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=../../packaging/icons/shackhub.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../packaging/icons/shackhub.ico")
            .set("ProductName", "ShackHub")
            .set("FileDescription", "ShackHub");
        if let Err(e) = res.compile() {
            // A missing resource compiler only costs the icon.
            println!("cargo:warning=no icon in shackhub.exe: {e}");
        }
    }
}
