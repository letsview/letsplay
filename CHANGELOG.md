# 바뀐 것

## 다음 판

- 앱을 켤 때 로고를 볼지 설정의 일반 탭에서 정할 수 있습니다
- 언어를 바꿀 때 화면이 깜빡이지 않습니다

## 0.1.0

첫 릴리스. 로컬 파일, WebDAV 서버, RTSP 카메라의 영상을 재생합니다.

- **재생**: 이어보기, 재생 목록과 이전·다음, 배속, 화면 비율, 그래픽 카드로 디코딩, 미디어 정보
- **서버와 카메라**: WebDAV 폴더 훑기, RTSP 실시간 재생과 끊겼을 때 다시 연결. 비밀번호는 시스템 키링에 둡니다
- **자막**: SRT·SMI·ASS 등. 이름이 같은 자막을 저절로 붙이고, 모양과 싱크를 바꿀 수 있습니다
- **소리**: 출력 장치 고르기, 작은 소리 키우기, 영상마다 소리 크기 맞추기
- **설정**: 단축키, 한국어·영어·일본어·중국어

### 받을 파일

| 파일 | 쓰는 곳 |
|---|---|
| `LetsPlay_0.1.0_amd64.AppImage` | 리눅스 어느 배포판이든. 실행 권한을 주고 켭니다 |
| `LetsPlay_0.1.0_amd64.deb` | Ubuntu 22.04 이상 |
| `LetsPlay_0.1.0_x64-setup.exe` | Windows (64비트) |

### 알아 둘 것

- Windows 설치 파일에는 서명이 없어 처음 켤 때 SmartScreen 경고가 나올 수 있습니다
- FFmpeg 재생 엔진은 AppImage 에만 있습니다. deb 와 Windows 는 libmpv 로 재생합니다
- libmpv 로 재생할 때 NVIDIA + Wayland 에서 최대화하면 창이 잠깐 멈출 수 있습니다
- AppImage 와 Windows 설치 파일에는 LGPL 로 빌드한 libmpv 와 FFmpeg 이 들어 있습니다. 소스와 빌드 방법은 저장소의 `scripts/libmpv.sh`·`scripts/libmpv-windows.sh` 에 있습니다
