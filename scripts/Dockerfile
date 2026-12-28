# AppImage 를 만드는 환경. 지원하는 가장 오래된 배포판에서 만들어야 다른 곳에서도 돈다
FROM ubuntu:22.04
COPY libmpv.sh /tmp/
RUN export DEBIAN_FRONTEND=noninteractive && apt-get update && apt-get install -y --no-install-recommends \
      $(/tmp/libmpv.sh --deps) libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev file curl ca-certificates xdg-utils patchelf desktop-file-utils \
    && pip install --no-cache-dir meson ninja && rm -rf /var/lib/apt/lists/*
ENV RUSTUP_HOME=/opt/rustup PATH=/opt/cargo/bin:$PATH
RUN curl -fsSL https://sh.rustup.rs | CARGO_HOME=/opt/cargo sh -s -- -y --profile minimal --default-toolchain 1.93.0 \
    && curl -fsSL -o /tmp/t.tgz https://github.com/tauri-apps/tauri/releases/download/tauri-cli-v2.12.4/cargo-tauri-x86_64-unknown-linux-gnu.tgz \
    && echo "820ae3c7580ca637cad15f65638960ee2a96e5a491e224691c86d6f25e6c9e8a  /tmp/t.tgz" | sha256sum -c && tar -xzf /tmp/t.tgz -C /opt/cargo/bin && rm /tmp/t.tgz
# 내려받은 크레이트와 Tauri 의 도구. 누구로 실행해도 쓸 수 있게
RUN mkdir -m 777 /cache
ENV HOME=/cache CARGO_HOME=/cache/cargo XDG_CACHE_HOME=/cache
WORKDIR /work
CMD ["bash", "-c", "[ -f .libmpv/lib/libmpv.so.2 ] || scripts/libmpv.sh; scripts/appimage.sh"]
