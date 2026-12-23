fn main() {
    println!("cargo:rerun-if-changed=assets/Method.ico");
    winresource::WindowsResource::new().set_icon("assets/Method.ico").compile().expect("embed icon");
}
