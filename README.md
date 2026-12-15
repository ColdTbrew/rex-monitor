<div align="center">

# ◆ rex·monitor

**Rex에 등록된 원격 호스트들의 CPU · 메모리 · GPU · 네트워크 · 디스크를 한 화면에서 실시간으로.**
SSH도, 원격 에이전트도, 원격 설치물도 없이 Rex 서버만으로.

[![CI](https://github.com/ColdTbrew/rex-monitor/actions/workflows/ci.yml/badge.svg)](https://github.com/ColdTbrew/rex-monitor/actions/workflows/ci.yml)
[![Release](https://github.com/ColdTbrew/rex-monitor/actions/workflows/release.yml/badge.svg)](https://github.com/ColdTbrew/rex-monitor/releases)
![Rust](https://img.shields.io/badge/rust-2024-orange?logo=rust)
![Platforms](https://img.shields.io/badge/macOS%20·%20Linux-lightgrey)

<img src="docs/screenshots/overview-120x35.png" alt="rex-monitor overview: 3 hosts with big digits, aurora charts, pulse heat strip and events" width="900">

</div>

> 스크린샷은 `tests/fake-bin/rex`의 가짜 데이터로 실제 바이너리를 돌려 캡처한 화면입니다.

## 왜 rex-monitor인가

- **Rex 네이티브 전송.** 원격 Rex 서버 안에 숨김 셸 블록을 하나 만들고, 그 안의 bash probe가 `/proc`을 builtin으로 읽어 프레임을 냅니다. sshd, Python, node_exporter, sudo 모두 필요 없습니다.
- **가볍게.** 같은 사용자로 같은 호스트 목록과 갱신 주기를 지정한 로컬 탭들은 `rex do` 수집기 하나를 공유합니다. 다른 기기나 다른 설정으로 접속해도 같은 Rex 서버에서 실행 중인 숨김 probe를 재사용합니다. 원격 수집 주기는 먼저 실행한 probe를 따릅니다.
- **고아 없음.** probe는 lease 안에 keepalive가 없으면 스스로 끝나고, 수집기는 TUI heartbeat가 멈추면 자기 세션을 지우고 끝납니다.
- **사용자 세션 불가침.** `rex-monitor` 라벨이 아닌 세션에는 attach, 입력, 종료를 절대 하지 않습니다.
- **보기 좋게.** 큰 세그먼트 숫자, braille 오로라 차트, PULSE 히트스트립, 히스테리시스가 있는 임계치 알림. 변화가 없으면 다시 그리지 않고 최대 15 fps입니다.

<table>
<tr>
<td width="62%"><img src="docs/screenshots/drilldown-s15.png" alt="drill-down view of one host"></td>
<td width="38%"><img src="docs/screenshots/compact-80x24.png" alt="compact 80x24 layout"></td>
</tr>
<tr>
<td align="center"><sub>드릴다운: 5분 CPU 차트, 코어별 사용률, 메모리 구성, TOP 프로세스, GPU</sub></td>
<td align="center"><sub>80×24에서는 컴팩트 카드로 자동 전환</sub></td>
</tr>
</table>

## 동작 방식

```mermaid
flowchart LR
    TUI["rex-monitor<br/>(Rust · ratatui)"] -->|"spawn · 감시"| Col["rex do collector.lua"]
    Col -->|"FIFO · JSON lines"| TUI
    TUI -->|"ctl 파일 · heartbeat"| Col
    Col -->|"block.method format<br/>block.event keepalive"| R1["s15 · Rex 서버<br/>숨김 블록: bash lease probe"]
    Col --> R2["s2 · Rex 서버"]
    Col --> R3["s6 · Rex 서버"]
```

호스트 목록은 `rex hosts list --json`에서 가져옵니다. 자세한 설계와 검증 상태는 [PLAN.md](./PLAN.md)에 있습니다.

## 설치

### 릴리즈 바이너리

[Releases](https://github.com/ColdTbrew/rex-monitor/releases)에서 플랫폼에 맞는 압축 파일을 받습니다.

| 플랫폼 | 파일 |
|---|---|
| macOS (Apple Silicon) | `rex-monitor-vX.Y.Z-aarch64-apple-darwin.tar.gz` |
| macOS (Intel) | `rex-monitor-vX.Y.Z-x86_64-apple-darwin.tar.gz` |
| Linux x86_64 | `rex-monitor-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz` |
| Linux arm64 | `rex-monitor-vX.Y.Z-aarch64-unknown-linux-gnu.tar.gz` |

```sh
tar xzf rex-monitor-*.tar.gz
install -m 755 rex-monitor-*/rex-monitor ~/.local/bin/
```

### 소스에서

```sh
cargo install --path .
```

`rex` CLI가 `PATH`에 있어야 합니다. 원격 호스트에는 `bash`만 있으면 됩니다(GPU 메트릭은 `nvidia-smi`가 있을 때만).

## 사용

```sh
rex-monitor                     # 대시보드
rex-monitor --hosts s15,s2      # 특정 호스트만
rex-monitor --interval 5        # 5초 주기
rex-monitor --dump --count 30   # 대시보드 대신 JSON lines 출력 (디버깅, 스크립트)
```

### Rex에 붙이기

`lua/resource_monitor.lua`를 Rex 설정 폴더에 두고 `~/.config/rex/init.lua`에서 불러옵니다.

```lua
require("resource_monitor").setup({
  bin = os.getenv("HOME") .. "/.local/bin/rex-monitor",
  keys = { open = "ctrl+b>m", pick = "ctrl+b>shift+m" },
})
```

| 키 | 동작 |
|---|---|
| `ctrl+b` `m` | 플로팅 레이어로 대시보드 열기 |
| `ctrl+b` `M` | 호스트 피커(`rex.ui.pick`)로 바로 새 셸 열기 |

> 플러그인 API(`session.new_layer`, 키바인딩 문법)는 아직 실측 검증 전입니다. PLAN.md §3.3을 보세요.

### 키맵

| 키 | 동작 |
|---|---|
| `←↑↓→` `hjkl` | 호스트 이동 |
| `⏎` `space` | 드릴다운: CPU 히스토리, 코어, 메모리, GPU, 프로세스 |
| `tab` `←→` | 드릴다운 중 다음/이전 호스트 |
| `z` | 차트 창 2m · 5m · 15m |
| `o` | 그 호스트에 새 셸 세션 열기 |
| `s` | 정렬: alerts · name · cpu · mem · load/c |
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
| `src/collector/share.rs` | 로컬 파일 잠금, Unix 소켓을 통한 구독과 수집기 재선출 |
| `src/frame.rs` | probe 와이어 포맷 파서 |
| `src/model.rs` | 델타, 링버퍼, 임계치 히스테리시스 |
| `src/ui.rs`, `src/ui/` | 이벤트 루프와 렌더링 |
| `lua/collector.lua` | 원격 세션·블록 수명주기, keepalive, GC |
| `lua/resource_monitor.lua` | Rex 플러그인 진입점 |
| `probe/linux.sh` | 원격 bash lease probe |

## 릴리즈

`Cargo.toml`의 `version`을 올리고 같은 이름의 태그를 푸시하면 GitHub Actions가 4개 타깃을 빌드해 릴리즈에 올립니다.

```sh
git tag v0.2.0 && git push origin v0.2.0
```

태그와 `Cargo.toml` 버전이 다르면 릴리즈는 실패합니다. 이미 있는 태그를 다시 빌드하려면 Actions 탭에서 **Release** 워크플로를 수동 실행하고 태그를 입력합니다.

## 상태

Phase 1 진행 중입니다. 파서, 수집기, TUI는 테스트와 가짜 Rex로 검증했고, 실제 s15·s2·s6에서의 장수명 연결과 미검증 API 확인이 남아 있습니다. 진행 상황은 [PLAN.md §13](./PLAN.md)을 보세요.
