# LetsPlay

로컬 파일·WebDAV·SMB·SFTP·FTP·RTSP 영상을 재생하는 플레이어. Tauri v2 + Rust. 리눅스와 Windows.

설치 파일은 [릴리스](https://github.com/letsview/letsplay/releases)에서 받는다. 바뀐 것은 [CHANGELOG.md](CHANGELOG.md)에 있다.

## 구조

```
ui/                    조작 화면(JS, 번들러 없음). 바탕이 투명하고 영상 위에 얹힌다. 앱·창 호출은 host.js 에만
ui/kit/                화면 부품(ui-button·ui-slider·ui-menu …). 브라우저 기본 요소는 여기서만 쓴다
ui/lang/               화면의 말. 한국어 문구가 열쇠이고 언어마다 표가 하나씩 있다
ui/theme/              모양 값(색·글꼴·모서리). 기본은 youtube.css
app/                   Tauri 앱. 엔진은 main.rs, 플랫폼은 platform.rs 에서 고른다
crates/core            중립 계층: MediaEngine · VideoSurface · FrameRenderer · FrameStream · Media
crates/webdav          WebDAV 폴더 훑기(core 의 Library). 재생은 엔진이 http 로 직접
crates/remote          SMB·SFTP·FTP(S) 폴더 훑기와 재생. 엔진은 이 셋을 모르므로 앱 안의 중계(127.0.0.1)가 읽어 http 로 건넨다
crates/session         서버 등록·카메라·실시간 재연결·재생 목록·이어보기·최근 본 것·설정(엔진과 OS 를 모른다)
crates/engine-mpv      libmpv 엔진. 실행 중에 불러온다. FFmpeg 엔진 없이 빌드하면 이것이 기본이다
crates/engine-ffmpeg   FFmpeg 엔진(기본. 소리·자막·색 변환을 직접 맡는다)
crates/audio-cpal      소리 장치로 내보내기(FFmpeg 엔진이 쓴다. libmpv 는 스스로 내보낸다)
crates/render-gl       프레임만 주는 엔진을 OpenGL 로 그리는 공용 렌더러
crates/platform-linux  웹 화면 아래의 GtkGLArea (X11·Wayland 공용)
crates/platform-windows  웹 화면 아래의 자식 창에 따로 도는 스레드가 OpenGL(WGL)로 그린다
```

규칙
- `core` 는 Tauri·mpv·FFmpeg·GTK 를 모른다. 엔진과 플랫폼도 서로 모른다(`scripts/test.sh` 가 검사).
- 파일 경로는 글자로 바꾸지 않는다(UTF-8 이 아닌 이름이 있다). 화면에는 이름만 보낸다.
- 비밀번호와 SFTP 의 개인 열쇠는 OS 키링과 메모리에만 둔다. 열쇠는 고를 때 읽어 들여, 나중에 파일을 옮기거나 지워도 된다. 설정·기록 파일에는 서버 id 와 경로만 남긴다.
- 앱 화면은 `ui-*` 부품과 테마 값만 쓴다. 새 테마는 `ui/theme/youtube.css` 를 베껴 값을 바꾸고 `index.html` 의 링크를 바꾼다.
- 화면에 보이는 말은 `tr("한국어")` 로 쓴다. 표에 빠진 말은 `scripts/words.mjs`(`scripts/test.sh` 가 부른다)가 알린다. 새 언어는 `ui/lang/en.js` 를 베껴 옮기고 `ui/lang/index.js` 와 설정의 목록에 더한다.
- 이전·다음(Page Up·Page Down)은 재생 목록 안에서 넘기고, 끝에서는 반대쪽으로 돈다. 하나뿐이면 처음부터 다시 튼다.
- 앱 안의 중계는 이 컴퓨터 안에서만 받고, 켤 때마다 바뀌는 열쇠가 주소에 있어야 답한다. 그 주소는 어디에도 남기지 않는다.
- SFTP 서버의 열쇠는 처음 접속할 때 지문을 기억하고, 달라지면 비밀번호를 보내기 전에 멈춘다. 저장된 비밀번호는 다른 서버나 덜 안전한 방식으로 보내지 않는다.
- 서버 주소의 경로가 맨 위 폴더다. SMB 는 첫 칸이 공유 이름이고 비우면 공유 목록이, SFTP·FTP 는 비우면 로그인한 폴더가 맨 위다. 포트·경로·숨김 폴더는 서버 창의 고급 옵션에서 정하고, 등록한 뒤에도 고칠 수 있다.
- 자막 파일은 톱니바퀴의 자막에서 열거나, 창에 끌어다 놓거나, 명령줄에 영상과 함께 준다. 영상과 이름이 같으면 저절로 붙는다. UTF-8 이 아니면 CP949 로 읽는다.
- 실험실(설정의 실험실 탭, 기본은 끔): 자막을 화면 왼쪽이나 오른쪽에 세로로 놓을 수 있다. 이때는 글자만 가져와 앱이 그리므로 ASS 의 자리와 효과는 사라지고, 그림으로 된 자막(PGS·VobSub)은 아래에 남는다.
- 엔진마다 다른 것은 `capabilities()` 로 알리고, 화면은 없는 기능을 숨긴다.
- 재생 엔진은 설정의 일반 탭에서 바꾼다(`--features ffmpeg` 로 빌드했을 때. AppImage 에는 들어 있고 deb 와 Windows 설치 파일에는 없다). 기본은 FFmpeg 이고, 없는 빌드에서는 libmpv 다. libmpv 는 NVIDIA + Wayland 에서 최대화하면 창이 멈추는 일이 있다(EGL_BAD_ALLOC, 원인 미상). FFmpeg 엔진은 그래픽 카드로 푼 그림을 보통 메모리로 받아 다시 올린다. 색 변환과 HDR 맞춤은 `render-gl` 의 셰이더가, 비월 주사 풀기는 FFmpeg 의 bwdif 가 한다.
- 새 엔진은 `lp_core::testkit::conformance` 를 통과해야 한다.

## 설치 파일 (Ubuntu 22.04 이상)

```sh
cd app && cargo tauri build                     # target/release/bundle/deb/*.deb
sudo apt install ./LetsPlay_*.deb               # libmpv 는 배포판의 것을 함께 설치한다
scripts/smoke.sh                                # 설치한 앱을 가짜 화면에서 띄워 영상이 나오고 종료 신호에 꺼지는지 확인
```

AppImage — 설치 없이 어느 배포판에서나. libmpv 와 FFmpeg 을 LGPL 로 직접 빌드해 넣는다(Ubuntu 22.04 컨테이너에서 빌드). 컨테이너 없이 하려면 Ubuntu 22.04 에서 `scripts/Dockerfile` 의 것을 설치하고 `scripts/libmpv.sh && scripts/appimage.sh`.

```sh
docker compose run --rm appimage                # target/release/bundle/appimage/*.AppImage
docker compose build                            # scripts/Dockerfile 이나 libmpv.sh 의 패키지를 바꿨을 때
```

Windows — 함께 넣을 libmpv 와 FFmpeg 은 리눅스의 컨테이너에서 AppImage 와 같은 버전으로 빌드하고, 설치 파일은 Windows 에서 만든다.

```sh
docker compose run --rm libmpv-windows          # .libmpv-windows/app/*.dll
cd app && cargo tauri build --bundles nsis      # (Windows 에서) target/release/bundle/nsis/*.exe
```

master 에 push 하면 GitHub Actions(`ci`)가 리눅스·Windows 시험을 돌리고, deb 는 우분투 22.04·24.04, AppImage 는 우분투·페도라에서, Windows 설치 파일은 Windows 에서 영상이 나오는지 본다. 만든 파일은 실행 결과의 산출물에 있다.

릴리스: `Cargo.toml` 의 버전과 `CHANGELOG.md` 를 고쳐 push 하고, 통과하면 같은 버전의 태그(`v0.1.0`)를 올린다. 위의 시험을 모두 통과해야 파일이 릴리스에 올라간다.

## 빌드 (Ubuntu 22.04 이상)

```sh
sudo apt install libwebkit2gtk-4.1-dev libmpv-dev libavformat-dev libavcodec-dev libswscale-dev libswresample-dev libavfilter-dev libasound2-dev libass-dev
# 또는 시스템에 설치하지 않고: scripts/sysroot.sh && . scripts/env.sh

cargo run -p letsplay -- 영상.mkv                    # libmpv
LETSPLAY_ENGINE=ffmpeg cargo run -p letsplay --features ffmpeg -- 영상.mkv
scripts/test.sh
```

| 환경 변수 | |
|---|---|
| `LETSPLAY_ENGINE` | `ffmpeg`(기본) · `mpv` · `fake`(라이브러리 없이 화면만). 설정에서 고른 것보다 먼저다 |
| `LETSPLAY_LOG=1` | 상태 변화와 초당 그린 횟수를 stderr 로 |
| `LETSPLAY_HWDEC=방식` | libmpv 의 `hwdec` 값을 직접 정한다(기본은 `auto-safe`, NVIDIA 에서는 `nvdec-copy`, Windows 에서는 `auto-copy-safe`) |
| `LETSPLAY_MPV_LOG=파일` | mpv 의 자세한 기록. **연 주소의 비밀번호가 그대로 남는다** |

## 남은 일

Windows(FFmpeg 엔진, 전용 설정) → 모바일

## 라이선스

[MIT](LICENSE-MIT) 또는 [Apache-2.0](LICENSE-APACHE) 가운데 원하는 것. libmpv·FFmpeg 은 이 저장소에 들어 있지 않으며 각자의 라이선스를 따른다. AppImage 와 Windows 설치 파일에는 고치지 않은 LGPL 빌드가 들어 있고, 소스와 빌드 방법은 `scripts/libmpv.sh`·`scripts/libmpv-windows.sh` 에 있다.
