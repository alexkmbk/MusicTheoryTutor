//! Встраивает иконку и название в exe пианино. GPUI сам берёт её и для окна.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon/icon.ico");
    winresource::WindowsResource::new()
        .set_icon("assets/icon/icon.ico")
        .set("ProductName", "Music Theory Tutor")
        .set("FileDescription", "Music Theory Tutor")
        // Посреднику иконка не нужна: его окна никто не видит.
        .compile_for("music-theory-tutor")
        .expect("не удалось встроить иконку");
}
