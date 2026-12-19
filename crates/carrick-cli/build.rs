//! On Windows, puts Carrick's icon and name inside carrick.exe, so the
//! Explorer and the taskbar show them instead of a blank program.

fn main() {
    println!("cargo:rerun-if-changed=../../packaging/carrick.ico");
    // Only for a Windows target, and only a Windows host can do it.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        #[cfg(windows)]
        icon();
    }
}

#[cfg(windows)]
fn icon() {
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon("../../packaging/carrick.ico")
        .set("ProductName", "Carrick")
        .set("FileDescription", "Carrick, from the terminal")
        .set("CompanyName", "Johan Socarras");
    resource.compile().expect("could not put the icon into carrick.exe");
}
