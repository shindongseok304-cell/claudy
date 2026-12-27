fn main() {
    println!("cargo:rerun-if-changed=res/app.rc");
    println!("cargo:rerun-if-changed=res/app.manifest");
    println!("cargo:rerun-if-changed=res/app.ico");
    println!("cargo:rerun-if-changed=Cargo.toml");
    // Windows 배포판에 담을 claudy-link.exe 의 절대 경로(없으면 담지 않는다)
    println!("cargo:rerun-if-env-changed=CLAUDY_LINK_EXE");
    println!("cargo::rustc-check-cfg=cfg(claudy_embed_link)");
    if let Some(p) = std::env::var("CLAUDY_LINK_EXE").ok().filter(|p| !p.is_empty()) {
        println!("cargo:rerun-if-changed={p}");
        println!("cargo:rustc-cfg=claudy_embed_link");
    }
    // 원격 화면 프로그램 두 개도 같은 방법으로 담는다
    println!("cargo::rustc-check-cfg=cfg(claudy_embed_grc)");
    let grc: Vec<String> = ["CLAUDY_GRC_HOST_EXE", "CLAUDY_GRC_VIEWER_EXE"]
        .iter()
        .filter_map(|k| {
            println!("cargo:rerun-if-env-changed={k}");
            std::env::var(k).ok().filter(|p| !p.is_empty())
        })
        .collect();
    if grc.len() == 2 {
        for p in &grc {
            println!("cargo:rerun-if-changed={p}");
        }
        println!("cargo:rustc-cfg=claudy_embed_grc");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // 실행 파일의 버전 정보를 Cargo.toml 의 version 과 맞춘다
        let ver = std::env::var("CARGO_PKG_VERSION").unwrap();
        let nums: Vec<&str> = ver.split('.').collect();
        let comma = format!("{},{},{},0", nums[0], nums.get(1).unwrap_or(&"0"), nums.get(2).unwrap_or(&"0"));
        let res = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("res");
        let rc = std::fs::read_to_string(res.join("app.rc"))
            .unwrap()
            .replace("FILEVERSION 0,4,0,0", &format!("FILEVERSION {comma}"))
            .replace("PRODUCTVERSION 0,4,0,0", &format!("PRODUCTVERSION {comma}"))
            .replace("\"0.4.0\"", &format!("\"{ver}\""))
            .replace("\"app.ico\"", &format!("\"{}\"", res.join("app.ico").display().to_string().replace('\\', "/")))
            .replace("\"app.manifest\"", &format!("\"{}\"", res.join("app.manifest").display().to_string().replace('\\', "/")));
        let out = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("app.rc");
        std::fs::write(&out, rc).unwrap();
        embed_resource::compile_for(&out, ["ClaudyManager"], embed_resource::NONE).manifest_required().unwrap();
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
            // mingw gcc 는 실행 파일마다 default-manifest.o(longPathAware, asInvoker)를 붙인다(specs 의 endfile).
            // res/app.manifest 와 같은 RT_MANIFEST id 1 이 둘 생기므로(ld: multiple non-default manifests),
            // 빈 COFF 개체를 같은 이름으로 두고 -B 로 먼저 찾게 해서 기본 매니페스트를 뺀다. 두 설정은 app.manifest 에 합쳤다
            let dir = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("no-default-manifest");
            std::fs::create_dir_all(&dir).unwrap();
            let machine: u16 = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
                Ok("x86") => 0x014c,
                Ok("aarch64") => 0xaa64,
                _ => 0x8664,
            };
            // IMAGE_FILE_HEADER 20바이트: 섹션·심볼 없는 개체
            let mut obj = machine.to_le_bytes().to_vec();
            obj.resize(20, 0);
            std::fs::write(dir.join("default-manifest.o"), obj).unwrap();
            println!("cargo:rustc-link-arg-bins=-B{}", dir.display().to_string().replace('\\', "/"));
        }
    }
}
