<div align="center">

# ◆ rex·monitor

[English](README.md) · **한국어**

**Rex에 등록된 원격 호스트들의 CPU · 메모리 · GPU · 네트워크 · 디스크를 한 화면에서 실시간으로.**
SSH도, 원격 에이전트도, 원격 설치물도 없이 Rex 서버만으로.

[![CI](https://github.com/ColdTbrew/rex-monitor/actions/workflows/ci.yml/badge.svg)](https://github.com/ColdTbrew/rex-monitor/actions/workflows/ci.yml)
[![Release](https://github.com/ColdTbrew/rex-monitor/actions/workflows/release.yml/badge.svg)](https://github.com/ColdTbrew/rex-monitor/releases)
![Rust](https://img.shields.io/badge/rust-2024-orange?logo=rust)
![Platforms](https://img.shields.io/badge/Windows%20·%20macOS%20·%20Linux-lightgrey)

<img src="docs/screenshots/overview-168x51.png" alt="서버 3대의 사용률 곡선, GPU 4개의 개별 카드, PULSE와 이벤트" width="100%">

</div>

> 스크린샷은 `rex-monitor v0.5.1`을 실행해 캡처했습니다. 그래프 변화를 보여 주기 위해 `tests/fake-bin/rex`의 모의 데이터에 주기적인 부하 변화를 추가하고 수집을 가속했습니다.

## 빠른 시작

Intel Mac을 지원하는 마지막 버전은 [v0.5.3](https://github.com/ColdTbrew/rex-monitor/releases/tag/v0.5.3)입니다. Linux x86-64와 ARM64는 계속 지원합니다.

로컬에서 `rex` CLI를 실행할 수 있어야 합니다. 모니터링할 Linux 호스트는 Rex에 등록되어 있어야 하며 Bash와 `/proc`을 사용합니다. NVIDIA GPU 지표를 보려면 원격 호스트에 `nvidia-smi`가 있어야 합니다.

### Windows x64

Windows 10/11 x64에서 WSL 없이 Linux 호스트를 모니터링합니다. Windows 호스트의 지표 수집은 지원하지 않습니다. [최신 릴리스](https://github.com/ColdTbrew/rex-monitor/releases/latest)에서 `x86_64-pc-windows-msvc.zip`과 해당 `.zip.sha256` 두 파일을 빈 폴더에 내려받고, 그 폴더에서 일반 사용자 권한으로 PowerShell을 실행하세요.

```powershell
$zip = Get-Item .\rex-monitor-v*-x86_64-pc-windows-msvc.zip
$expected = (Get-Content "$($zip.FullName).sha256" -Raw).Split(' ')[0]
if ((Get-FileHash $zip.FullName -Algorithm SHA256).Hash -ne $expected) {
    throw "SHA-256 mismatch"
}
$dest = Join-Path $env:LOCALAPPDATA 'Programs\rex-monitor'
Expand-Archive -LiteralPath $zip.FullName -DestinationPath $dest -Force
$exe = Join-Path $dest "$($zip.BaseName)\rex-monitor.exe"
rex hosts list --json
& $exe rex install
& $exe rex status
& $exe
```

단축키가 필요 없다면 `rex install`과 `rex status` 두 줄을 건너뛰세요. 등록한 경우 Rex에서 **Ctrl+B**를 눌렀다 놓고 **M**을 누르면 다시 열립니다. Windows의 기본 설정 파일은 `%APPDATA%\rex\init.lua`이며 `REX_CONFIG`가 우선합니다. 자동 업데이트는 사용자 프로필 아래의 쓰기 가능한 폴더에서 관리자 권한 없이 실행할 때 동작합니다. 수동 업데이트 명령은 `& $exe --update`입니다.

### macOS 및 Linux

로그인한 GitHub CLI(`gh`)를 사용합니다. 아래 명령은 Apple Silicon Mac 또는 Linux(glibc)에 맞는 최신 정식 릴리스를 받아 체크섬을 확인하고 `~/.local/bin/rex-monitor`에 설치합니다. 기존 파일이 있으면 교체합니다. GitHub CLI가 없다면 [직접 설치](#설치)를 참고하세요.

```sh
(
  set -eu
  case "$(uname -s)-$(uname -m)" in
    Darwin-arm64)  target=aarch64-apple-darwin ;;
    Linux-aarch64) target=aarch64-unknown-linux-gnu ;;
    Linux-x86_64)  target=x86_64-unknown-linux-gnu ;;
    *) echo "Unsupported platform" >&2; exit 1 ;;
  esac
  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
  cd "$work"
  gh release download -R ColdTbrew/rex-monitor -p "*-$target.tar.gz*"
  if command -v sha256sum >/dev/null; then
    sha256sum -c ./*.sha256
  else
    shasum -a 256 -c ./*.sha256
  fi
  tar xzf ./*.tar.gz
  mkdir -p "$HOME/.local/bin"
  install -m 755 ./rex-monitor-*/rex-monitor "$HOME/.local/bin/rex-monitor"
)
```

호스트 목록을 확인하고 Rex에 단축키와 액션을 등록합니다. 새 터미널에서도 실행하려면 셸 시작 파일에 아래 `export` 줄을 추가하세요.

```sh
export PATH="$HOME/.local/bin:$PATH"
rex hosts list --json
rex-monitor rex install
rex-monitor rex status
```

Rex에서 **Ctrl+B**를 눌렀다 놓고 **M**을 누르세요. 방향키로 호스트를 고른 뒤 **Enter**로 상세 화면을 열고 **o**로 해당 서버의 셸을 열 수 있습니다. 단축키가 필요 없다면 마지막 두 줄 대신 `rex-monitor`만 실행하세요.

## 왜 rex-monitor인가

- **Rex 네이티브 전송.** 원격 Rex 서버 안에 숨김 셸 블록을 하나 만들고, 그 안의 bash probe가 `/proc`을 builtin으로 읽어 프레임을 냅니다. sshd, Python, node_exporter, sudo 모두 필요 없습니다.
- **가볍게.** 같은 사용자와 CLI 버전으로 같은 호스트 목록과 갱신 주기를 지정한 로컬 탭들은 `rex do` 수집기 하나를 공유합니다. 다른 기기나 다른 설정으로 접속해도 같은 Rex 서버에서 동일 버전의 숨김 probe를 재사용합니다. 원격 수집 주기는 먼저 실행한 probe를 따릅니다.
- **고아 없음.** probe는 lease 안에 keepalive가 없으면 스스로 끝나고, 수집기는 TUI heartbeat가 멈추면 자기 세션을 지우고 끝납니다.
- **사용자 세션 불가침.** `rex-monitor` 라벨이 아닌 세션에는 attach, 입력, 종료를 절대 하지 않습니다.
- **멀티 GPU.** 큰 카드에서는 GPU별 사용률, VRAM 사용률, 그래프를 두 열로 표시합니다. GPU가 4개면 2×2로 배치하고, 공간이 부족하면 요약 표시로 전환합니다. PULSE는 서버별 평균 사용률을 보여 줍니다.
- **GPU와 VRAM 비교.** 실선은 GPU 사용률, 보라색 점선은 VRAM 사용률입니다. 두 선은 같은 0~100% 눈금을 사용합니다. 그래프 높이가 한두 줄이면 왼쪽에 GPU, 오른쪽에 VRAM 이력을 표시합니다. 평균과 최댓값은 GPU 사용률 기준입니다.
- **GPU 갱신 주기.** GPU 사용률, VRAM 점유율, 온도는 2초마다 수집합니다. GPU가 4개 이상인 호스트는 개요 화면에서 전력, 클록, 팬 속도, 메모리 활동률, 스로틀링 상태를 약 20초마다 갱신합니다. 상세 화면을 열 때와 이후 5프레임마다 추가로 조회합니다. 조회 사이에 짧게 발생한 전력 변화나 스로틀링은 놓칠 수 있습니다.
- **사용률 추이.** 상단 카드에는 배경을 채우지 않고 모서리가 둥근 실선을 그립니다. 사용률이 높아질수록 선이 청록색에서 골드, 코랄 레드로 바뀝니다. 공간이 충분하면 그래프 아래에 평균과 최고 사용률도 표시합니다. 하단 PULSE에서는 서버별 사용률을 파스텔 색상으로 비교할 수 있습니다.

<table>
<tr>
<td width="62%"><img src="docs/screenshots/drilldown-s15.png" alt="s15 상세 화면의 CPU 이력, 코어별 부하, 메모리, 프로세스와 GPU 4개"></td>
<td width="38%"><img src="docs/screenshots/compact-80x24.png" alt="80×24 터미널에서 서버 3대를 보여 주는 컴팩트 화면"></td>
</tr>
<tr>
<td align="center"><sub>Enter로 선택한 서버의 CPU, 메모리, 프로세스와 GPU 확인</sub></td>
<td align="center"><sub>80×24에서는 컴팩트 카드로 자동 전환</sub></td>
</tr>
</table>

## 동작 방식

```mermaid
flowchart LR
    TUI["rex-monitor<br/>(Rust · ratatui)"] -->|"spawn · 감시"| Col["rex do collector.lua"]
    Col -->|"FIFO / Windows stdout · JSON lines"| TUI
    TUI -->|"ctl 파일 · heartbeat"| Col
    Col -->|"block.method format<br/>block.event keepalive"| R1["s15 · Rex 서버<br/>숨김 블록: bash lease probe"]
    Col --> R2["s2 · Rex 서버"]
    Col --> R3["s6 · Rex 서버"]
```

호스트 목록은 `rex hosts list --json`에서 가져옵니다. 자세한 설계와 검증 상태는 [PLAN.md](https://github.com/ColdTbrew/rex-monitor/blob/main/PLAN.md)에 있습니다.

## 설치

### 릴리즈 바이너리 (macOS 및 Linux)

[Releases](https://github.com/ColdTbrew/rex-monitor/releases)에서 플랫폼에 맞는 압축 파일 하나와 같은 이름의 `.sha256` 파일을 빈 디렉터리에 받습니다. macOS에서는 `shasum -a 256 -c ./*.sha256`, Linux에서는 `sha256sum -c ./*.sha256`을 실행해 체크섬이 일치하는지 확인한 뒤 설치하세요.

| 플랫폼 | 파일 |
|---|---|
| macOS (Apple Silicon) | `rex-monitor-vX.Y.Z-aarch64-apple-darwin.tar.gz` |
| Linux x86_64 | `rex-monitor-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz` |
| Linux arm64 | `rex-monitor-vX.Y.Z-aarch64-unknown-linux-gnu.tar.gz` |

```sh
mkdir -p ~/.local/bin
tar xzf rex-monitor-*.tar.gz
install -m 755 rex-monitor-*/rex-monitor ~/.local/bin/
```

### 소스에서

```sh
git clone https://github.com/ColdTbrew/rex-monitor.git
cd rex-monitor
cargo install --locked --path .
```

`rex` CLI가 `PATH`에 있어야 합니다. 원격 Linux 호스트에는 Bash와 `/proc`이 필요합니다(GPU 메트릭은 `nvidia-smi`가 있을 때만).

## 사용

```sh
rex-monitor                     # 대시보드
rex-monitor --hosts s15,s2      # 특정 호스트만
rex-monitor --interval 5        # 5초 주기
rex-monitor --dump --count 30   # 대시보드 대신 JSON lines 출력 (디버깅, 스크립트)
```

### 자동 업데이트

홈 디렉터리에 설치한 사용자 소유의 `rex-monitor`는 대시보드를 실행하면 백그라운드에서 GitHub 최신 정식 릴리즈를 확인합니다. 기본 확인 주기는 24시간이며, 원격 수집기가 더 최신이면 추가로 확인합니다. 새 버전이 있으면 GitHub의 SHA-256 값과 배포 체크섬을 모두 비교하고 새 실행 파일의 버전을 검사한 뒤 기존 파일을 한 번에 교체합니다. 자동 업데이트가 켜진 대시보드는 기존 실행 인자로 재시작합니다. 재시작할 때 선택한 카드와 화면 기록은 초기화됩니다.

```sh
rex-monitor --check-update       # 설치하지 않고 최신 버전 확인
rex-monitor --update             # 즉시 확인하고 새 버전이 있으면 설치
rex-monitor --no-auto-update     # 이번 대시보드에서 자동 확인 끄기
export REX_MONITOR_NO_AUTO_UPDATE=1  # 이 환경에서 자동 확인 끄기
```

업데이트에는 로컬 `curl`과 설치 폴더 쓰기 권한이 필요합니다. 자동 확인은 `--dump`, 디버그 빌드, `target` 경로, root 실행에서 생략합니다. 자동 확인이나 검증이 실패해도 기존 파일로 계속 실행할 수 있습니다. 실패 원인은 `--update`로 확인할 수 있습니다.

### 연결 자동 복구

정상 수집 중이던 호스트에서 Rex API 제어 연결 읽기 오류가 두 번 연속 발생하면 로컬 수집 프로세스를 다시 시작합니다. 대시보드는 그대로 유지되며 같은 수집기를 공유하는 다른 호스트도 잠시 갱신이 지연될 수 있습니다. 서버 재부팅으로 수집기 블록이 로그인 셸로 복원된 경우 해당 셸을 보존하고 실행 중인 수집기를 다시 찾습니다. 없으면 새로 시작합니다.

### 수집기 버전 동기화

CLI, 로컬 Lua 수집기, 원격 Bash 수집기는 하나의 릴리즈 번호를 사용합니다. 서버에 별도 설치할 필요가 없습니다. 화면의 `rex ... rev ...`는 Rex 서버 자체의 버전입니다.

- 버전이 일치하는 수집기의 데이터만 표시합니다. 원격 수집기가 더 오래되면 기존 소유자에게 종료를 요청하고, 기존 수집기가 사라진 뒤 새 버전을 시작합니다. 전환 중에는 잠시 수집이 끊길 수 있습니다.
- 원격 수집기가 더 최신이면 로컬 대시보드가 GitHub 정식 릴리즈를 확인합니다. 업데이트를 끈 환경에서는 `rex-monitor --update`를 실행한 뒤 다시 시작하세요. `--dump`는 자동으로 업데이트하지 않으며 더 최신인 원격 버전을 만나면 오류로 종료합니다.
- **v0.2.0 이하에서 처음 전환할 때** 기존 수집기는 버전 정보와 종료 요청을 지원하지 않습니다. 각 기기의 구형 CLI를 한 번 교체하고 기존 대시보드와 `--dump`를 종료해야 합니다. 기존 Rex 세션에 일반 셸이 같이 있다면 먼저 다른 세션으로 옮기세요. 기존 수집기가 사라지면 새 대시보드가 자동으로 연결을 재시도합니다.

### Rex 플러그인 설치 및 사용

Rex의 [사용자 정의 액션](https://www.superlogical.com/rex/docs/customize/actions)으로 대시보드를 열려면 로컬에서 한 번 설치하세요. 터미널에서 `rex-monitor`만 실행할 때는 이 단계가 필요 없습니다. v0.3.1 이하에는 `rex` 하위 명령이 없으므로 먼저 플러그인을 지원하는 버전을 설치하세요.

```sh
rex-monitor rex install
rex-monitor rex status
```

설치 후 Rex 커맨드 팔레트에서 `Rex Monitor`를 검색하거나 [단축키](https://www.superlogical.com/rex/docs/customize/key-sequences)를 순서대로 누릅니다. 예를 들어 `Ctrl+B`를 눌렀다 놓고 `M`을 누르면 대시보드가 열립니다.

| 커맨드 팔레트 | 기본 단축키 | 동작 |
|---|---|---|
| Rex Monitor | `Ctrl+B` → `M` | 플로팅 레이어에서 대시보드 열기 |
| Rex Monitor in a Tab | 없음 | 새 탭에서 대시보드 열기 |
| Rex Monitor: Jump to Host… | `Ctrl+B` → `Shift+M` | 호스트를 선택해 새 셸 열기 |

원격 세션에서 대시보드를 열면 로컬에 새 모니터링 세션을 만들고 그곳으로 이동합니다. 호스트 선택 목록은 대시보드가 마지막으로 저장한 수치를 사용하며 15초 이상 지난 값에는 경과 시간이 표시됩니다.

설치 명령은 현재 실행 파일의 경로를 Rex 설정에 등록하고 설정 파일 옆의 `plugins/rex-monitor/init.lua`에 내장 Lua 코드를 설치합니다. macOS와 Linux에서 설정 파일은 `REX_CONFIG`, `$XDG_CONFIG_HOME/rex/init.lua`, `~/.config/rex/init.lua` 순으로 결정됩니다. 설정 검사나 적용에 실패하면 기존 파일을 복원합니다.

- **단축키가 충돌하면** `rex keymap`으로 기존 바인딩을 확인하세요. 예전 가이드에 따라 `require("resource_monitor").setup(...)`을 직접 추가했다면 해당 호출을 제거하고 다시 설치하세요.
- **액션이 보이지 않으면** `rex config check`로 설정 오류를 확인하고 `rex config reload` 후 `rex actions`에서 `rex_monitor_open`, `rex_monitor_tab`, `rex_monitor_pick`을 확인하세요.
- **CLI를 업데이트하면** 설치한 플러그인도 함께 동기화됩니다. 실행 파일을 다른 경로로 옮겼다면 새 위치에서 `rex-monitor rex install`을 다시 실행하세요.
- **연동만 제거하려면** `rex-monitor rex uninstall`을 실행하세요. CLI와 다른 Rex 설정은 그대로 유지됩니다.

### 키맵

| 키 | 동작 |
|---|---|
| `←↑↓→` `hjkl` | 호스트 이동 |
| `⏎` `space` | 드릴다운: CPU 히스토리, 코어, 메모리, GPU, 프로세스 |
| `tab` `←→` | 드릴다운 중 다음/이전 호스트 |
| `z` | 차트 창 2m · 5m · 15m |
| `o` | 그 호스트에 새 셸 세션 열기 |
| `s` | 이름순(기본, s2 → s3 → s6 → s15) · cpu · mem · load/c · alerts 순으로 정렬 전환 |
| `v` | 밀도: auto · full · compact · list |
| `H` | PULSE 첫 메트릭 바꾸기 |
| `/` | 호스트 이름 필터 |
| `p` | 현재 화면 일시정지 (다른 화면은 계속 갱신) |
| `a` | 알림 확인 (배너 숨김) |
| `t` `m` | 컬러/모노 테마 · 모션 켜기/끄기 |
| `esc` `q` | 드릴다운 닫기 · 개요에서 `q`는 종료 |

## 개발

```sh
cargo test                       # 파서, 델타, 임계치, UI 글리프, 수집기 시나리오(lua5.1 있으면)
lua5.1 tests/collector_harness.lua .   # 가짜 Rex 서버 위 수집기 시나리오만
PATH="$PWD/tests/fake-bin:$PATH" cargo run -- --dump --count 3 --interval 1
PATH="$PWD/tests/fake-bin:$PATH" cargo run                  # 가짜 호스트 3대로 TUI
```

`tests/fake-bin/rex`는 `rex hosts list --json`과 `rex do`를 흉내 냅니다. `rex do`는 `lua5.1`로 진짜 `lua/collector.lua`를 돌리고, Rex 서버 API는 `tests/fake_rex_lib.lua`가 s15·s2·s6 프로필로 응답합니다.

| 경로 | 역할 |
|---|---|
| `src/main.rs` | CLI, `--dump` |
| `src/discovery.rs` | `rex hosts list --json` |
| `src/collector.rs` | 자산 설치, `rex do` spawn·재시작, FIFO, ctl heartbeat |
| `src/collector/share.rs` | 로컬 파일 잠금, Unix 소켓 또는 Windows 로컬 명명된 파이프를 통한 구독과 수집기 재선출 |
| `src/frame.rs` | probe 와이어 포맷 파서 |
| `src/model.rs` | 델타, 링버퍼, 임계치 히스테리시스 |
| `src/ui.rs`, `src/ui/` | 이벤트 루프와 렌더링 |
| `lua/collector.lua` | 원격 세션·블록 수명주기, keepalive, GC |
| `src/plugin.rs` | Rex 플러그인 설치, 상태 확인, 동기화, 제거 |
| `lua/resource_monitor.lua` | Rex 플러그인 진입점 |
| `probe/linux.sh` | 원격 bash lease probe |

## 릴리즈

`Cargo.toml`의 `version`을 올리고 같은 이름의 태그를 푸시하면 GitHub Actions가 4개 타깃을 빌드해 릴리즈에 올립니다.

```sh
git tag v0.5.2 && git push origin v0.5.2
```

태그와 `Cargo.toml` 버전이 다르면 릴리즈는 실패합니다. 이미 있는 태그를 다시 빌드하려면 Actions 탭에서 **Release** 워크플로를 수동 실행하고 태그를 입력합니다.

## 상태

Phase 1 진행 중입니다. 파서, 수집기, TUI는 테스트와 가짜 Rex로 검증했고, 실제 s15·s2·s6에서의 장수명 연결과 미검증 API 확인이 남아 있습니다. 진행 상황은 [PLAN.md §13](https://github.com/ColdTbrew/rex-monitor/blob/main/PLAN.md)을 보세요.
