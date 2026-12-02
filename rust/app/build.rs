use std::{env, path::Path};

fn main() {
    println!("cargo:rustc-check-cfg=cfg(nibble_web)");
    println!("cargo:rerun-if-changed=../../web/dist");
    if Path::new("../../web/dist/index.html").is_file() {
        println!("cargo:rustc-cfg=nibble_web");
    } else if env::var("PROFILE").as_deref() == Ok("release") {
        panic!("the web build is missing; run npm ci and npm run build in web/");
    }
}
