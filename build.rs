use std::{env, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=res");
    let out = format!("{}/app.o", env::var("OUT_DIR").unwrap());
    // Linux에서는 앞에 대상 이름이 붙고, Windows의 MinGW에서는 그냥 windres다
    let ok = ["x86_64-w64-mingw32-windres", "windres"]
        .iter()
        .find_map(|w| Command::new(w).args(["res/app.rc", "-O", "coff", "-o", &out]).status().ok())
        .expect("windres (mingw-w64)가 필요합니다")
        .success();
    assert!(ok, "windres 실패");
    println!("cargo:rustc-link-arg-bins={out}");
}
