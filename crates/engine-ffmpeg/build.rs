fn main() {
    println!("cargo:rerun-if-changed=src/shim.c");
    println!("cargo:rerun-if-changed=src/subs.c");
    let mut b = cc::Build::new();
    b.file("src/shim.c").file("src/subs.c").warnings(true).flag_if_supported("-Werror=implicit-function-declaration").flag_if_supported("-Wno-deprecated-declarations");
    // shim 을 먼저 링크해야 뒤의 라이브러리에서 함수를 찾는다
    let libs: Vec<_> = ["libavfilter", "libavformat", "libavcodec", "libswscale", "libswresample", "libavutil", "libass"]
        .iter()
        .map(|l| pkg_config::Config::new().cargo_metadata(false).probe(l).unwrap_or_else(|e| panic!("{l} 개발 파일이 필요함(scripts/sysroot.sh 뒤 . scripts/env.sh): {e}")))
        .collect();
    libs.iter().flat_map(|l| &l.include_paths).for_each(|p| {
        b.include(p);
    });
    b.compile("lpff");
    for l in &libs {
        l.link_paths.iter().for_each(|p| println!("cargo:rustc-link-search=native={}", p.display()));
        l.libs.iter().for_each(|n| println!("cargo:rustc-link-lib={n}"));
    }
}
