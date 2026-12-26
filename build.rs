//! Puts the logo and the app's name into the exe, where Windows looks for them.

fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=assets/Arisuviewer.ico");
    winresource::WindowsResource::new()
        .set_icon("assets/Arisuviewer.ico")
        .set("ProductName", "Arisuviewer")
        // The volume mixer and Task Manager show this one.
        .set("FileDescription", "Arisuviewer")
        .compile()
}
