# rex-monitor 프로젝트 설계 및 구현 계획 (`PLAN.md`)

> **스택:** Rust (`tokio` + `ratatui`) TUI 바이너리 + Rex Lua(5.1) 수집기 `rex do collector.lua` + 원격 bash lease probe
> **목표:** Rex에 등록된 여러 원격 호스트의 리소스를 **Rex 서버만을 통해**(SSH 없이, 원격 설치물 없이) 실시간으로 보여 주는, 가볍고 아름다운 Rex 네이티브 대시보드
> **문서 상태:** 이 문서가 권위 있는 계획이다(2026-12-10 개정). 이전 판의 SSH 중심 설계(영구 SSH 스트리밍, ControlMaster, `init.lua` 정적 파싱, `/tmp` 캐시)는 실측 결과에 따라 폐기했다. 모든 "실측" 수치는 2026-12-10 라이브 세션에서 s15/s2/s6과 로컬 macOS에서 잰 값이고, "목표"·"추정" 수치는 구현 후 실측으로 확인해야 하는 값이다.

---

## 0. 결정 요약

| 항목 | 결정 | 근거 |
|---|---|---|
| 전송 | **Rex 서버 API만 사용.** 원격 Rex 서버 안에 숨김(detached) 셸 블록을 만들고 그 안에서 bash lease probe를 돌린다. probe는 interval마다 스스로 프레임을 그리고(self-clocked), 수집기는 `block.method format`으로 읽으며 `block.event`(paste)는 keepalive·모드 변경에만 쓴다 | 엔드포인트는 sshd가 아니라 Tailscale 위의 Rex 서버다(`ssh` → 22번 포트 Connection refused). PoC 경로의 API는 rev 19에서도 동작한다(§2.3 "검증됨" 항목). 나머지는 Phase 1에서 확인 |
| 아키텍처 | **TUI(Rust) 1개 → `rex do collector.lua` 자식 프로세스 1개 → 호스트당 lease 블록 1개** | push-loop PoC: 프로세스 1개로 3대를 수집할 때 RSS 약 46 MB, CPU는 6초 동안 0.02 s. 6초를 넘는 장수명 연결과 lease 수집기 비용은 미검증(Phase 1) |
| 고아 방지 | 원격 쪽은 lease(keepalive가 lease 동안 없으면 probe가 스스로 종료), 로컬 쪽은 ctl 파일 heartbeat(TUI가 죽으면 수집기가 스스로 종료), GC(라벨이 정확히 `rex-monitor`인 빈/죽은 세션을 두 번 연속 확인한 뒤에만, §4.5) | PoC에서 poke 없이 8초가 지나자 블록이 스스로 사라졌다 |
| 스크롤백 | 프레임마다 `\e[H\e[2J\e[3J`를 먼저 출력해 `format` 결과가 최신 프레임만 담게 한다 | 실측: 6줄만 반환됨 |
| GPU | 틱마다 `nvidia-smi`를 띄우지 않는다. lease probe 안에서 `nvidia-smi -lms 2000`을 `coproc`으로 한 번 띄우고, probe가 끝날 때 함께 끝낸다 | 실측: 1회 spawn에 20–50 ms, 약 17–21 MB(s2·s15). coproc은 약 22 MB이고 누적 CPU가 거의 0(s15에서 검증, s2는 Phase 1) |
| 탐색 | `rex hosts list --json`(+ OFF 원인을 붙일 때 `rex hosts check`) | 런타임 진실 소스. `init.lua` 정적 파싱은 폐기 |
| UX | **"Fleet Aurora"**: 카드 그리드, 큰 세그먼트 숫자, value-ramp braille "오로라" 차트, PULSE 히트스트립. 변화가 없으면 프레임도 없고 상한은 15 fps | §10 |
| SSH | MVP 범위 밖이다. Rex에 등록되지 않은 호스트를 위한 **선택적 후속 폴백**으로만 남긴다 | §4.7 |
| 호환성 | api revision 19/31/37이 섞인 환경에서 동작해야 한다. 원격 업그레이드에 의존하지 않는다 | §9 |

---

## 1. 프로젝트 목표 및 개요

### 1.1 배경
Rex(Superlogical)는 로컬 UI 클라이언트(`libghostty` 기반)와 로컬·원격 `rex server` 데몬을 묶는 멀티호스트 터미널 환경이다. 사용자는 GPU/연산 서버 여러 대(s15: TITAN Xp ×4, 251.8 GiB / s2: A100 80GB ×1, 약 128 GiB / s6, 약 128 GiB)에 Rex로 붙어 작업한다. 각 호스트의 CPU/메모리/load/GPU/네트워크/디스크를 한 화면에서 보고, 이상이 있는 호스트로 바로 들어가고 싶다.

### 1.2 핵심 목표
1. **Rex 네이티브 전송:** 원격 수집은 Rex 서버 API로만 한다. SSH, 원격 에이전트, 원격 설치물, sudo가 모두 필요 없다. 원격에는 설치물 없이 기존 `bash`·`/proc`과 기존 도구(`df`, `ps`, `nvidia-smi`)만 쓴다.
2. **가벼움(1급 요구사항):** "리소스 조금 들어야 한다." 로컬은 프로세스 2개(TUI 약 15 MB 목표, 수집기는 push-loop PoC에서 약 46 MB 실측)다. 원격은 호스트당 bash 1개(+ GPU 호스트는 nvidia-smi 1개)다. 목표: 정상 프레임 fork 0회(Phase 1 측정). 일시정지하면 원격 부하가 0이 된다.
3. **가장 아름다운 TUI:** "누가 봐도 '와, 진짜 쓰고 싶다'고 느낄 정도로." 단, 60 fps로 다시 그리는 방식은 쓰지 않는다. 아름다움은 레이아웃·색·글리프에서 나와야 한다.
4. **사용자 세션 불가침:** rex-monitor가 만들지 않은 세션(예: `sparkling-meadow`, `qwen-kernel`, `silent-harbour`, `twilight-savanna`)에는 attach, 입력, 종료를 절대 하지 않는다.
5. **Rex 워크플로우 통합:** 키바인딩으로 플로팅 레이어 대시보드를 열고, `rex.ui.pick`으로 빠른 호스트 피커를 띄운다.

### 1.3 비목표 (MVP)
- 프로세스 kill/시그널 등 원격 제어 기능(드릴다운 프로세스 표는 읽기 전용이다)
- 장기 저장, 알림 전송(Slack 등), Prometheus 연동
- Rex 미등록 호스트(SSH 폴백, §4.7)
- 원격 Rex 업그레이드 자동화(§9.2: 운영자가 결정할 일)

---

## 2. 전제 사실 (2026-12-10, 검증·미검증 구분)

### 2.1 환경
- 로컬: macOS, Rex `1.0.1`(api revision **31**). Rex 터미널 안에서 실행한다.
- 호스트(`rex hosts list --json`): `s15`, `s2`, `s6`. 엔드포인트는 `*-rex.<tailnet>.ts.net`의 Rex 서버이고, sshd가 아니다.
- 원격 Rex: **s15·s2·s6 모두 `1.0.2-preview.2`(rev 37, preview 채널, 사용자 승인으로 2026-12-10 업그레이드됨)**. 업그레이드 전 s2·s6은 `0.1.0-preview.23`(rev 19)였다. 모두 linux_amd64이고 `~/.local/bin/rex`의 사용자 로컬 바이너리를 systemd **user** `rex.service`로 돌린다. passwordless sudo는 없다.
- 원격 셸: `/bin/sh` → dash(`read -t` 없음), `/usr/bin/bash` 있음.

### 2.2 이전 판 §2의 Lua 전제 수정
이전 판은 "Rex Lua에는 타이머가 없고 `rex.exec`는 블로킹 요청-응답뿐"이라고 전제했다. **이 전제는 틀렸다.** Rex 1.0.1의 Lua 5.1 런타임에서 확인한 사실은 다음과 같다.
- `rex.every(sec, fn)`, `rex.sleep`, `rex.stop()`이 동작한다. 타이머와 장수명 스크립트가 가능하다.
- `rex.exec.start`가 비동기 핸들(userdata)을 반환한다. `rex.exec`는 항상 **로컬**에서 실행된다(`server` 옵션은 경고와 함께 무시되고, `rex -S X do -e`도 로컬에서 돈다).
- `rex.server(label)`이 `{session, block, call}`을 반환하고, `rex.server('s15').call(method, params)`는 **원격 서버의 API**를 호출한다. 실패하면 `(nil, err)`를 반환한다.
- `rex.json.encode/decode`, `rex.ui.pick`이 있다.
- `rex do script.lua --for DURATION`으로 장수명 스크립트를 돌릴 수 있고, `print()`는 stdout으로 나간다. 로컬 `rex do --help`는 `--for`를 "stop listening for events after DURATION"으로 설명한다. `--for`를 생략했을 때 `rex.every` 스크립트가 무기한 도는지는 미검증이다(Phase 1).
- 표준 `io`/`os`가 있다(로컬 확인: `echo hello | rex do -e 'print(io.read("*l"))'`가 `hello`를 출력하고, `io.open`·`os.time`은 함수다). 단 `io.read`는 블로킹이다.
- 전역 CLI 옵션 `--timeout DURATION`은 "limit each connection and nonstreaming request"(기본 10s)다. 이것이 연결 **수명**까지 제한하는지, 접속·요청 시간만 제한하는지는 미검증이다. 지금까지 가장 오래 산 연결은 lease PoC의 약 9.5초다(Phase 1 첫 관문, §13).

즉 Lua만으로도 원격 수집기를 만들 수 있다. 다만 Lua에는 풍부한 TUI 렌더링 수단이 없으므로 **렌더링은 Rust가, Rex API 호출은 Lua가** 맡는다(§3).

### 2.3 Rex API 사실
**검증됨(rev 19 원격 + rev 31 클라이언트, lease 경로는 rev 37에서 재확인)**

| API | 용도 | 비고 |
|---|---|---|
| `session.create {label}` → `{session_id}` | 수집 전용 세션 생성 | 라벨은 정확히 `rex-monitor` |
| `session.attach {session_id}` | 같은 연결에서 세션 범위 호출 허용 | 빠뜨리면 `409 conflict: stream is not attached to session` |
| `session.new_block {session_id, flavor:"com.superlogical.terminal.shell", label, options:{shell:"none", command:[...]}}` | **숨김 블록**(어떤 창에도 표시되지 않음)에서 probe 실행 | |
| `block.event {…, event:{type:"paste", payload:{text:"\n"}}}` | probe에 keepalive·요청 1줄 전달 | `"\n"`이 `read` 1회를 풀어 준다. 요청 본문 `d L6 T2`도 그대로 도착한다(2026-12-10 맥북, rev 37 3대, probe의 `N` 줄 echo로 확인) |
| `block.method {…, method:"format", args:{format:"text"}}` → `{content}` | 화면 텍스트 읽기 | `unwrap`/`trim` 인자는 미검증(§4.6) |
| `session.describe_block` | 블록 생존 확인 | lease 만료 후 `null` |
| `session.destroy` | 정리 | |

**미검증 — Phase 1에서 rev 19·37 모두 확인**

| API | 용도 | 확인할 것 |
|---|---|---|
| `session.list` | GC | **rev 37 확인:** `{sessions:[{session_id,label}]}`. 블록 수는 없다 |
| `session.list_blocks` | GC | **rev 37 확인:** attach가 필요하다(없으면 409 `stream is not attached`). 응답은 `{blocks:[{block_id,label,flavor,owner,placement,…}]}`이고, 비면 배열이 아닌 `{blocks:{}}`가 온다 |
| `server.version` | 카드 footer, OS·rev 판별 | **rev 37 확인:** `{rex_version, platform:"linux_amd64", commit, built_at, dirty, api_revision}` |
| 한 연결에서 여러 세션 attach | GC | **rev 37 확인:** 한 연결에서 다른 세션에 attach해도 기존 세션의 `block.method`·`new_block`은 계속 동작한다. 다른 인스턴스 연결에 대한 영향은 미확인 |
| 로컬 `session.new_layer {bounds, focus}`, `session.new_window`, 키바인딩 문법, `rex config check/reload` | 플러그인(§3.3) | 레이어 블록이 어느 서버에서 도는지 |

사용하지 않기로 한 것: `rex capture`(CLI 프로세스 비용, §3.2), `rex block stream`(CLI 1.0.1에서 `not implemented`), `data.connect`(WebSocket 프로토콜 재구현, §3.2).

---

## 3. 아키텍처

### 3.1 결정: 3계층 단일 경로

```mermaid
flowchart LR
    subgraph Local["로컬 (macOS, Rex 1.0.1)"]
        Key["Rex 키바인딩\nctrl+b>m / ctrl+b>M"] --> Plugin["lua/resource_monitor.lua\n(init.lua에서 로드)"]
        Plugin -->|"session.new_layer\n(플로팅 84%)"| TUI
        Plugin -->|"rex.ui.pick"| Cache[("~/Library/Caches/rex-monitor/\nsnapshot.json")]
        TUI["rex-monitor\n(Rust · tokio · ratatui)"] -->|"spawn 1회 · 감시"| Col["rex do collector.lua\n(장수명 Lua 수집기)"]
        Col -->|"FIFO: JSON lines"| TUI
        TUI -->|"ctl-PID.json\n(heartbeat · pause · detail · interval)"| Col
        TUI -->|"상태 변화 시·최대 15초마다·종료 시\n원자적 쓰기 (+ history.bin)"| Cache
        TUI -->|"시작 시 1회"| Disc["rex hosts list --json"]
    end
    subgraph Remote["원격 Rex 서버 (호스트당)"]
        Sess["세션 'rex-monitor'"] --> Blk["숨김 셸 블록\nbash lease probe (self-clocked)\n(+ nvidia-smi coproc)"]
    end
    Col -->|"rex.server(h).call\nblock.method format (틱마다)\nblock.event paste (keepalive·모드)"| Sess
```

**역할 분담**
- **TUI(Rust 바이너리, `rex-monitor`):** 호스트 탐색, 수집기 spawn과 감시(재시작), 프레임 파싱(`frame.rs`), 카운터 델타 계산, 링버퍼, 상태 판정(OK/WARN/CRIT/STALE/OFF), 렌더링, 스냅샷 캐시 쓰기, **warm start 히스토리**. 수집기 스크립트와 probe 스크립트는 `include_str!`로 바이너리에 내장하고, 시작할 때 캐시 디렉터리의 **내용 해시 경로**(`collector-<sha8>.lua`, `linux-<sha8>.sh`)에 없을 때만 원자적으로 설치한다. 버전이 다른 두 바이너리가 동시에 돌아도 서로의 자산을 덮어쓰지 않는다.
- **warm start:** TUI는 종료할 때와 30초마다 호스트별 링버퍼(최근 450샘플 × 6시리즈, f32, 호스트당 약 11 KB)를 `cache_dir/rex-monitor/history.bin`에 원자적으로 쓴다. 시작할 때 15분보다 젊은 항목을 읽어 `dim`으로 그리고, 끊긴 구간에 `╳` 표식을 둔 뒤 라이브 샘플을 이어 붙인다. 그래서 레이어를 열자마자 오로라와 PULSE가 차 있다.
- **수집기(`lua/collector.lua`, `rex do`로 실행):** 호스트별 세션·블록 수명주기, read/keepalive 루프, 재연결과 백오프, GC, 메타(버전·rev) 조회. 해석은 하지 않는다. 프레임 본문을 그대로 JSON 한 줄로 내보낸다.
- **lease probe(`probe/linux.sh`, 원격 bash):** interval마다 `/proc`을 builtin으로 읽어 한 프레임을 출력한다(self-clocked). 요청 줄로 모드(드릴다운)·lease·interval을 바꾼다. keepalive가 lease 시간 동안 없으면 스스로 종료한다.

### 3.2 검토한 대안과 기각 이유
| 대안 | 내용 | 기각 이유 |
|---|---|---|
| A. 원래 설계: 영구 SSH 스트리밍 + ControlMaster | 호스트당 `ssh host 'while …'` | 엔드포인트가 Rex 서버다. `ssh` → 22번 포트 Connection refused. sshd를 따로 열려면 원격 설정이 필요하고, "Rex 서버를 통해서만"이라는 사용자 요구에도 어긋난다 |
| B. 틱마다 CLI spawn (`rex -S h capture -b B --trim`) | Rust가 호스트·틱마다 CLI를 호출 | 1회 70–80 ms, CPU 약 10 ms이지만 **매번 새 프로세스(RSS 약 44 MB)**다. 3대 × 0.5 Hz면 초당 1.5회 44 MB 프로세스를 만든다. 가벼움 요구에 정면으로 어긋난다 |
| C. `rex block stream` | 블록 출력 스트리밍 | CLI 1.0.1에서 `Error: command "rex block stream" is not implemented` |
| D. `data.connect` WebSocket 직접 연결 | Rust가 `/api/data`(`rex.data.terminal.v1`)에 직접 붙음 | 티켓 발급, 같은 연결에서의 `session.attach`, 프레이밍 등 Rex 와이어 프로토콜을 재구현해야 한다. 버전(19/31/37) 사이의 변경을 우리가 따라가야 한다. 이득(약 46 MB 절약)에 비해 유지 비용이 크다. §15의 후속 최적화 후보로만 남긴다 |
| E. 순수 Lua UI (`rex do`에서 렌더링 또는 `rex.ui.pick`만) | Rust 없이 Lua로 전부 | Lua 쪽에는 셀 단위 스타일, diff 렌더링, 입력 루프가 없다. §10의 디자인을 구현할 수 없다. 빠른 피커(`rex.ui.pick`)로만 쓴다 |
| F. 원격 push 루프 (`while :; do …; sleep 2; done`) | 원격이 알아서 계속 출력 | PoC 첫 버전이다. 수집기가 죽으면 원격 루프가 영원히 남는다(고아). pause해도 원격 부하가 남는다. bash가 없는 호스트를 위한 **수명 제한 폴백**으로만 남긴다(§6.5) |
| **채택: 장수명 Lua 수집기 + lease 블록** | | 프로세스 1개(push-loop PoC 46 MB), 원격 고아 없음, pause 시 원격 0, PoC 경로는 rev 19부터 동작, Rex 와이어 프로토콜은 Rex 자신의 Lua 바인딩이 처리. 수집기의 장수명(> 10 s) 연결 유지는 Phase 1 첫 관문 |

### 3.3 Lua 플러그인 진입점 (`lua/resource_monitor.lua`)

#### TODO — Rex 플러그인 연동 (보류)

- [ ] [Rex Lua API](https://www.superlogical.com/rex/docs/reference/lua)에 맞춰 `rex.action`의 `keywords`를 문자열로 수정한다. v0.3.0에서는 테이블을 전달해 Rex 1.0.1의 `rex config check`가 실패한다.
- [ ] `rex-monitor rex install/status/uninstall`을 구현한다. 기존 설정을 보존하고 단축키 충돌을 검사한다. 설정 검증이나 재적용에 실패하면 원래 설정으로 복구한다.
- [ ] CLI 업데이트 시 설치된 Lua 플러그인의 버전도 동기화한다.
- [ ] 실제 Rex에서 커맨드 팔레트, 단축키, 플로팅 레이어, 새 탭, 호스트 선택 후 셸 이동을 검증한다. 원격 세션에 포커스가 있을 때도 실행 위치를 확인한다.
- [ ] 설치·재설치·제거·복구 회귀 테스트를 추가하고 README에 검증된 사용법을 반영한다.

#### 설계
`~/.config/rex/init.lua`에서 `dofile`/`require`로 로드한다. 아래의 `session.new_layer`(`bounds`/`focus`), `session.new_window`, 키바인딩 문법 `ctrl+b>m`, `rex config check && rex config reload`, 다른 호스트에 새 세션과 창을 여는 방법은 **모두 미검증**이다(Phase 1에서 `rex config --help`와 Lua 문서로 확인, §2.3).
- `resource_monitor_open`(`ctrl+b>m`): 플로팅 레이어(`bounds = {x=0.08, y=0.08, w=0.84, h=0.84}, focus = true`)를 열고 그 안의 셸 블록에서 `rex-monitor --layer`를 **절대 경로**로 실행한다(`opts.bin` 기본값 `~/.cargo/bin/rex-monitor`). 모니터 블록은 **항상 로컬(home) 서버**에 만든다. 포커스된 세션이 원격 사용자 세션(예: s15의 `sparkling-meadow`)이면 그 세션에 레이어를 붙이면 macOS 바이너리가 원격에서 돌거나 사용자 세션에 블록이 추가된다. 그래서 로컬 레이어를 만들 수 없으면 로컬 창을 대신 열고, rex-monitor가 만들지 않은 세션에는 레이어·블록을 절대 추가하지 않는다. 레이어 폭이 78칸보다 작으면 TUI가 List 티어로 그린다(§10.3).
- `resource_monitor_tab`(선택): 상시 모니터링용 로컬 창(`session.new_window`).
- `resource_monitor_pick`(`ctrl+b>M`): **사용자별 캐시 파일**(`dirs::cache_dir()/rex-monitor/snapshot.json`, 즉 macOS는 `~/Library/Caches/rex-monitor/`, Linux는 `$XDG_CACHE_HOME` 또는 `~/.cache/rex-monitor/`)을 읽어 `rex.ui.pick`에 `● s2  cpu 87%  mem 78%` 형식으로 띄운다. `/tmp`는 쓰지 않는다(다중 사용자 노출과 정리 문제). 스냅샷이 15초보다 오래됐어도 피커는 즉시 열고, 캐시 값을 회색으로 경과 시간과 함께 보여 준다(`s2  cpu 87% · 3m ago`). 첫 항목은 `◆ open monitor`(`resource_monitor_open` 실행)다. 호스트 선택은 수집을 기다리지 않는다. 라이브 값은 탭 모드나 열린 레이어가 있을 때만 있다(TUI가 스냅샷을 쓰므로).
- 피커에서 호스트를 고르면 `open_shell(host)`(§4.5 규칙 6–8)로 그 호스트에 **새 사용자 셸 세션**을 만들고 창을 연다. 기존 사용자 세션에는 attach하지 않는다.

---

## 4. 전송: Rex lease 숨김 블록

### 4.1 호스트별 수명주기
```mermaid
sequenceDiagram
    participant C as collector.lua
    participant R as 원격 Rex 서버
    participant P as bash lease probe (숨김 블록)
    C->>R: GC (시작 시 1회 + 30초마다, §4.5 규칙 2): session.list → 라벨 일치 후보마다 session.attach → session.list_blocks → 조건 충족 시 destroy → 자기 세션에 다시 session.attach
    C->>R: session.create {label:'rex-monitor'}
    C->>R: session.attach {session_id}
    C->>R: server.version (CONNECTING 진입마다, rev가 바뀌면 meta 이벤트)
    C->>R: session.new_block {shell:'none', command:['bash','-c',PROBE,'rexmon',LEASE,INTERVAL]}
    R->>P: 실행 (stty -echo, caps 탐지, nvidia-smi coproc, 프레임 0 즉시 출력)
    loop 매 틱 (기본 2 s)
        C->>R: block.method format → 최신 프레임 (N … END N)
        opt lease/2마다 또는 모드 변경 시
            C->>R: block.event paste "\n" (keepalive) 또는 "d L6 T2\n" 등
        end
        P->>P: interval마다 스스로 화면 지우고 프레임 N+1 출력
    end
    Note over C,P: keepalive가 lease 동안 없으면 probe 종료 → coproc kill(trap EXIT, 신호는 exit) → 블록 소멸
    C->>R: 종료/일시정지 시 poke 중단 + session.destroy
```

- **self-clocked probe(채택, Phase 1에서 검증):** probe는 요청이 없어도 interval마다 프레임을 만든다. 수집기는 틱마다 `format` 1회를 부르고, paste는 keepalive와 모드 변경(`d`, `L…`, `T…`) 때만 보낸다. keepalive는 lease/2 안에 도착해야 하고 틱에서만 보낼 수 있으므로 `max(1, ⌊lease / (2 × interval)⌋)`틱마다 보낸다. **기본값(lease 6 s, interval 2 s)에서는 매 틱이라 RPC 절감이 없다**(호스트당 틱마다 2개). 절감(약 1.3–1.5개)은 Phase 1에서 p99_tick으로 더 긴 lease를 정당화하고 그만큼 긴 고아 창(수집기 크래시 후 probe 생존 시간)을 받아들일 때만 생긴다. 그래도 self-clocked를 채택하는 이유는 프레임 생성이 수집기 틱 지터와 분리되고, 빠른 시작·interval 변경이 요청 줄 하나로 끝나기 때문이다. lease 메커니즘(`read -t` 만료 → 종료)은 PoC와 같지만 이 루프 자체는 미검증이다. **폴백:** Phase 1에서 문제가 나오면 검증된 pull 루프(틱마다 `"\n"` poke → probe가 1프레임 출력)로 돌아간다. 그때는 한 틱 안에서 "프레임 N 읽기 → N+1 요청" 순서로 파이프라이닝한다.
- **값의 나이:** 수집기 틱과 probe 주기는 서로 맞물리지 않으므로 화면 값은 최대 1 interval 늦다. 시간 기준은 수집기 시각이 아니라 프레임의 `U`(원격 `/proc/uptime`)라서 이 어긋남이 델타에 들어가지 않는다(§4.3).
- **중복 제거:** 키는 `(block_id, N)`이다. 새 블록을 만들면 `last_N = -1`로 초기화한다. 같은 block_id에서 N이 줄어들면 이상으로 보고 블록을 다시 만든다.
- **빠른 시작:** probe는 시작하자마자 프레임 0을 출력하고, 첫 대기만 1초(`read -t 1`)로 한 뒤 interval로 돌아간다. 수집기는 블록 생성 후 +0.3 s와 +1.3 s에 읽고(두 프레임으로 1초 CPU 델타) 그다음부터 틱 주기를 따른다. MEM/load/GPU는 프레임 0부터, CPU는 프레임 1부터 그린다. 그 전까지 카드는 warm start 값을 dim으로 보여 준다(§3.1).
- **lease 길이:** `lease = max(6, 3 × interval, 2 × p99_tick)`초. p99_tick은 수집기가 실제로 잰 틱 소요 시간이다. lease와 interval은 **요청 줄로 바꾼다**(`L<sec>`, `T<sec>`). probe는 `case`/`${tok#L}` builtin으로 파싱해 변수만 바꾸므로 interval·lease 변경 때 블록을 다시 만들지 않는다. 수집기는 새 값을 담은 요청을 먼저 보낸 뒤 자기 틱을 바꾼다.
- **호출 데드라인과 느린 호스트:** 수집기의 호스트 호출은 순차다. 응답 없는 호스트 하나가 호출을 막으면(현재 기본 `--timeout` 10 s > lease 6 s) 같은 틱의 다른 호스트가 keepalive를 놓쳐 함대 전체가 STALE·재생성으로 번진다. 규칙:
  1. 모든 원격 호출에 데드라인을 둔다. 수단은 전역 `rex --timeout T do collector.lua`인데, 이 옵션이 연결 **수명**까지 자르는지 접속·요청 시간만 자르는지 모른다. 수명까지 자르면 작은 T는 수집기의 장수명 연결을 죽인다. 그래서 T 값은 Phase 1 첫 관문(§13)에서 의미를 확인한 뒤 정한다.
  2. 한 호스트 호출이 실패·타임아웃되면 그 호스트만 `fails++` 하고 다음 호스트로 넘어간다.
  3. 마지막 호출이 interval보다 오래 걸린 호스트는 **느린 레인**으로 옮겨 N틱마다만 부른다. OFFLINE 호스트의 재연결 시도는 메인 틱 밖에서 틱당 최대 1개만 한다.
  4. 호출을 제한할 수 없으면 호스트마다 별도 `rex.every` 콜백·코루틴으로 나누는 방안을 Phase 1에서 확인한다(Rex Lua가 동시에 돌리는지).
- **틱 경계 이벤트:** 수집기는 한 틱의 모든 호스트 처리를 마친 뒤 `{"t":"tick","seq":N}` 1줄을 낸다(§4.4).

### 4.2 lease probe 골격
```bash
# command: bash -c "$PROBE" rexmon "$LEASE" "$INTERVAL"
lease=${1:-6} iv=${2:-2} miss=0 first=1; stty -echo 2>/dev/null; exec 2>/dev/null
trap 'kill "$NVS_PID" 2>/dev/null' EXIT; trap exit HUP TERM INT   # 신호는 exit로 바꿔 EXIT trap이 GPU 샘플러를 정리
if ((BASH_VERSINFO[0] >= 4)) && command -v nvidia-smi >/dev/null; then   # caps: 1회만 탐지
  eval 'coproc NVS { exec nvidia-smi --query-gpu=index,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw \
                      --format=csv,noheader,nounits -lms 2000; }'          # bash 3.x 파서가 coproc을 보지 않게 eval
fi
frame                                                    # 프레임 0: 즉시 출력
while :; do
  IFS= read -t "$((first ? 1 : iv))" -r req; rc=$? first=0
  if ((rc == 0)); then miss=0; for tok in $req; do case $tok in d) drill=1;; n) drill=0;; i) sendI=1;; L*) lease=${tok#L};; T*) iv=${tok#T};; esac; done
  elif ((rc > 128)); then ((++miss * iv >= lease)) && exit   # 타임아웃: keepalive 없이 lease가 지나면 종료
  else exit; fi                                          # EOF(pty 닫힘): 바로 종료
  frame
done
# frame()는 루프 앞에 정의한다: o=$'\e[H\e[2J\e[3J'; /proc/stat·meminfo·loadavg·uptime·net/dev 를 builtin read로 읽어 o+=…
#          GPU: kill -0 "$NVS_PID" 확인 후 read -t 0.05 -u "${NVS[0]}" 로 쌓인 줄을 비우고 index별 최신 줄만 유지
#          printf '%sEND %s\n' "$o" "$n"
```
실제 구현은 `probe/linux.sh`에 있다(이 골격에 맞게 고쳐야 한다: `trap`, self-clocked 루프, 요청 파싱, `read -t 0.05`). 프레임 전체를 변수 하나에 모아 `printf` 한 번으로 출력하므로 `format`이 반쯤 그려진 화면을 읽을 확률이 낮다. 수집기는 `END N`이 없는 화면을 버린다. `read -t 0.05`는 s15에서 검증된 값이다(0.01은 미검증).

### 4.3 프레임 와이어 포맷 (probe → 수집기 → TUI)
줄 단위이고 공백으로 구분한다. 첫 토큰이 태그다. `frame.rs`가 파싱하고 픽스처 테스트(§14)가 이 형식을 고정한다. 모든 줄은 80칸 미만으로 유지한다(줄 접힘에 기대지 않기 위해, §4.6).

| 태그 | 필드 | 출처 | 주기 |
|---|---|---|---|
| `N` | 프레임 번호, 마지막 요청 문자열 | probe 카운터 | 매 프레임 |
| `C` | `user nice system idle iowait irq softirq steal …` | `/proc/stat` 첫 줄 | 매 프레임 |
| `I` | `hostname kernel ncpu bash_version` | `/proc/sys/kernel/*`, `cpuN` 행 수, `BASH_VERSION` | 블록 생성 후 첫 프레임 1회(+ 요청 `i` 시). TUI가 호스트별로 캐시하고 재연결 시 갱신 |
| `K` | `idx user nice …` (한 줄에 여러 코어를 묶어 80칸 미만) | `/proc/stat` `cpuN` | 드릴다운(`d`)만 |
| `M` | `MemTotal MemAvailable SwapTotal SwapFree Buffers Cached` (kB) | `/proc/meminfo` | 매 프레임 |
| `L` | `load1 load5 load15 run/total` | `/proc/loadavg` | 매 프레임 |
| `U` | `uptime_s` (0.01 s 해상도, 단조) | `/proc/uptime` | 매 프레임. **델타의 시간 기준** |
| `NET` | `name rx_bytes tx_bytes` (인터페이스마다 1줄; lo, veth, docker, br-, virbr, cni, flannel, cali, tun, tap, `tailscale*` 제외) | `/proc/net/dev` | 매 프레임 |
| `D` | `mount size_kB used_kB` | `timeout 3 df -lkP -x tmpfs …` (로컬 FS만) | 15프레임마다(약 30 s) + 드릴다운 |
| `GI` | `index name mem_total` | `nvidia-smi --query-gpu=index,name,memory.total` 1회 | probe 시작 시 1회(lease당 fork 1회) |
| `G` | `index,util,mem_used,mem_total,temp,power age_s` | nvidia-smi coproc | GPU 호스트, 매 프레임(최신 값 + 마지막 수신 후 경과 초). coproc이 죽으면 `G! dead` |
| `P` | `pid user pcpu pmem rss_kB args(≤ 40자)` | `timeout 2 ps -eo pid=,user:12=,pcpu=,pmem=,rss=,args= --sort=-pcpu` 출력을 builtin `read` 루프로 받아 상위 12줄만 | 드릴다운 중 5프레임마다(약 10 s) |
| `END` | 프레임 번호 | | 프레임 끝 |

- **델타:** CPU%는 jiffy 비율이라 벽시계가 필요 없다. NET B/s의 Δt는 `U`의 차이다. 카운터 샘플과 같은 원격 시계이므로 수집기·파이프·틱 지터가 들어가지 않는다. `U`가 줄어들면 재부팅이다. 모든 델타 기준선을 버리고 이벤트를 낸다.
- **키별 기준선:** NET은 인터페이스별, `G`는 GPU index별, `K`는 코어별로 델타를 따로 계산해 합친다. 처음 나타난 키는 기준선만 잡는다. 음수 델타(리셋)와 물리적으로 불가능한 값(예: > 100 Gbit/s × Δt)은 그 샘플만 버린다. `tailscale*`을 빼는 이유는 Rex 트래픽 자체가 Tailscale 위로 가므로 물리 인터페이스와 이중 계산되기 때문이다.
- **파서 규칙:** `^(N|C|I|K|M|L|U|NET|D|GI|G|G!|P|END) `로 시작하는 줄만 받고 나머지(모르는 태그, 파싱 불가 줄)는 무시하되 프레임의 나머지는 유지한다. 첫 줄은 `N`, 마지막 줄은 `END`이고 두 번호가 같아야 한다. 렌더 전에 C0/C1 제어 문자는 U+FFFD로 바꾼다.
- **신뢰할 수 없는 문자열:** `P`의 `args`와 `I`의 hostname은 공유 서버의 아무 사용자나 정할 수 있다(ESC, CR, 가짜 `END 99` 줄). probe는 출력 전에 `c=${c//[^[:print:]]/?}`(builtin)로 치환한다.
- **ps 주의:** `pcpu`는 프로세스 수명 평균이라 순간 부하와 다르다. 정렬 참고용으로만 쓰고 표 제목에 `avg` 를 붙인다. `timeout`은 D-state 프로세스나 걸린 NFS에서 probe가 영원히 멈추지 않게 한다.

### 4.4 TUI ↔ 수집기 프로토콜
- **수집기 → TUI (FIFO `events-<PID>.fifo`, JSON lines):** `{"t":"hello","hosts":[…],"interval":2}`, `{"t":"state","host":"s2","state":"connecting|online|offline|paused","err":…}`, `{"t":"meta","host":"s15","version":"1.0.2-preview.2","rev":37}`, `{"t":"frame","host":"s2","block":"…","rtt_ms":41,"body":"…END 42"}`, `{"t":"tick","seq":N}`, `{"t":"fatal","err":…}`, `{"t":"bye"}`. `rtt_ms`는 그 틱의 `block.method format` 호출 1회 왕복 시간(수집기 측정)이다. stdout으로 쓰지 않는다: `rex do`는 끊긴 stdout에 쓰는 순간 SIGPIPE로 즉사해 원격 세션을 정리하지 못한다(실측). FIFO는 fd 1/2가 아니므로 EPIPE 오류로 잡힌다. stderr는 `collector-<PID>.log` 파일로 보내고, stdout EOF는 수집기 종료 신호로만 쓴다. 수집기는 별도 프로세스 그룹으로 띄워 탭을 닫을 때 SIGHUP을 같이 맞지 않게 한다. TUI는 `frame`을 모델에만 반영하고, draw·트윈·하트비트는 `tick`을 받을 때 1회 시작한다(§10.9).
- **TUI → 수집기 (ctl 파일):** `rex do`의 Lua는 `io.read`로 stdin을 읽을 수 있지만(로컬 확인) 블로킹이라 `rex.every` 루프를 멈춘다. 그래서 논블로킹으로 읽을 수 있는 **사용자별 캐시 디렉터리의 `ctl-<PID>.json`**(`{"nonce":"…","quit":false,"paused":false,"detail":"s15","interval":2,"beat":N}`)을 `io.open`으로 읽는다. `rex.exec`로 ctl을 읽는 방식은 금지한다(틱당 로컬 fork). 수집기는 실행 인자로 받은 nonce와 다르면 종료한다. TUI는 `beat`를 별도 1 Hz 타이머가 아니라 `tick` 수신 시(일시정지 중에는 5초마다) 올리고 tmp + rename으로 원자적으로 쓴다. 수집기는 틱마다(일시정지 중에는 5초마다) 이 파일을 읽는다.
- **로컬 고아 방지:** 수집기는 `beat`가 연속 K번 읽는 동안 변하지 않으면(K = `max(15, 4 × interval) / interval`) 또는 ctl 파일이 사라지면 자기 세션을 destroy하고 종료한다. 한 틱이 `3 × interval`보다 길었으면 Mac 절전에서 깨어난 것으로 보고 1틱을 유예한다. FIFO 쓰기 실패(EPIPE)에서도 즉시 세션을 정리하고 종료한다(kill -9로 검증). TUI는 `kill_on_drop`에 기대지 않는다. 정상 종료에서는 `quit=true`를 쓰고 `interval + 2`초 기다린 뒤 kill한다. 시작할 때 PID가 없거나 mtime이 60초보다 오래된 `ctl-*.json`을 지운다.
- **실행과 수명:** `rex do <collector-sha8>.lua --for <긴 값>`으로 실행한다. `--for`의 정확한 의미와 생략 시 동작은 Phase 1에서 확인하고, 그 결과로 값을 정한다. 수집기 수명은 ctl의 quit/heartbeat로만 끝난다. `bye`나 `--for` 만료로 끝나면 백오프 없이 바로 다시 spawn한다.
- **수집기 감시:** 수집기가 예기치 않게 끝나면(`Exited`) TUI는 헤더에 `collector restarting`을 표시하고 2 → 4 → … → 30초 백오프로 다시 spawn한다. 원격에 남은 블록은 lease로 사라지고, 빈 세션은 새 수집기가 GC한다.
- **수집기 싱글턴(Phase 4):** 캐시 디렉터리의 `collector.lock`(PID 기록). 두 번째 TUI는 새 수집기를 띄우지 않고 자기 `ctl-<PID>.json`을 등록한다. 수집기는 틱마다 최신 상태를 `state.json`에 원자적으로 쓰고 TUI들이 이를 구독한다. 마지막 TUI가 떠난 뒤 60초 linger 후 종료한다. 그 사이 레이어를 다시 열면 원격 세션·블록·NVML이 warm 상태라 즉시 표시된다.

### 4.5 세션 위생 (하드 룰)
1. **수집용** 세션의 라벨은 정확히 `rex-monitor`이고 블록 라벨은 `rex-monitor-probe`다. `o`/피커가 여는 사용자 셸 세션은 이 라벨을 쓰지 않는다(규칙 6).
2. **GC 후보:** 라벨이 정확히 `rex-monitor`이고 (블록 0개 **또는** 모든 블록이 `rex-monitor-probe`이면서 `2 × lease` 이상 프레임 번호가 변하지 않음)인 세션을, **30초 이상 떨어진 두 번의 연속 GC 스캔에서 같은 session_id로** 확인했을 때만 destroy한다. 이 수집기가 이번 실행에서 만든 세션은 후보가 아니다. 블록 재생성은 항상 새 블록을 먼저 만들고 옛 블록을 지운다(make-before-break). 그래서 살아 있는 세션은 블록이 0개인 순간이 없다. 두 조건이 다른 인스턴스(레이어와 탭 동시 실행, 다른 Mac)의 생성 직후 세션과, 재시작 후 복원된 죽은 세션을 함께 다룬다. GC는 시작할 때와 이후 30초마다 돈다.
3. GC의 attach: `session.list_blocks`가 attach를 요구하면 GC는 후보마다 attach한 뒤 **자기 세션에 다시 attach**한다. 한 연결에서 다른 세션에 attach하는 것이 기존 attach를 깨거나 다른 인스턴스의 연결을 깨는지는 Phase 1에서 확인한다. 깨면 GC는 별도 `rex.server` 핸들을 쓰거나 시작 시 1회로 제한하고, 블록이 있는 세션에는 attach하지 않는다.
4. 다른 라벨의 세션은 목록 조회 외에는 어떤 호출도 하지 않는다. 사용자 세션을 UI에 띄우지도 않는다.
5. 수집기가 destroy하는 세션은 **이번 실행에서 자기가 만든 session_id**와 규칙 2의 GC 후보뿐이다. 재연결할 때(`fail`) 이전 세션을 destroy하지 못했으면 그 세션은 규칙 2에 걸린다.
6. `o`/피커가 만드는 세션은 라벨 `<host>-shell`을 쓰고(`rex-monitor`는 절대 아님), 만들자마자 사용자 소유다. 수집기는 그 id를 기록하지 않고 GC·destroy 대상도 아니다.
7. `o`는 같은 Lua 진입점(`rex do -e 'require("resource_monitor").open_shell("s2")'`)으로 구현해 코드 경로를 하나로 둔다. 이 경로는 Phase 1에서 rev 19와 37에 대해 확인한다.
8. 레이어 모드에서 `o`는 창이 열린 뒤 레이어를 닫아 포커스가 새 셸로 가게 한다.

### 4.6 화면/스크롤백
프레임마다 `\e[H\e[2J\e[3J`를 출력하면 `format`(text)이 최신 프레임만 돌려준다(실측). 블록의 스크롤백이 자라지 않으므로 원격 Rex 서버의 메모리도 늘지 않는다. `format` 인자는 검증된 `{format:"text"}`를 기본으로 쓴다. `unwrap`/`trim` 인자는 미검증이다(CLI `rex capture --trim`만 확인됨). Phase 1에서 rev 19/37 모두 확인하고, 받아들여지면 호스트별 capability로 기억해 쓴다. 거부(오류)되면 `{format:"text"}`로 폴백한다. 줄 접힘에 기대지 않도록 probe는 모든 줄을 80칸 미만으로 유지한다(`K`는 여러 코어를 한 줄에, `P`의 args는 40자로 자름). 6줄보다 긴 드릴다운 프레임(코어가 가장 많은 s15)이 화면+스크롤백 경로로 온전히 오는지는 픽스처로 확인한다.

### 4.7 SSH 폴백 (MVP 범위 밖, 후속 선택 사항)
Rex에 등록되지 않은 호스트(예: `~/.ssh/config`에만 있는 장비)를 위한 선택 기능이다. 하게 되면 같은 lease probe를 `ssh -T -o BatchMode=yes … bash -c "$PROBE"`의 stdin/stdout으로 돌린다. 요청은 stdin 줄, 응답은 stdout 프레임이다. TUI 쪽에는 `Transport` 트레이트를 두고 이벤트 형식은 그대로 쓴다. **코어에는 SSH 코드를 넣지 않는다.** Phase 4 이후에 실제 요구가 생기면 착수한다.

---

## 5. 호스트 탐색

- **유일한 진실 소스: `rex hosts list --json`.** 형식은 `{home, hosts:[{host:{id,label,endpoints,added_from,updated_at}, from, held}]}`이다. TUI가 시작할 때 1회 실행해 `label` 목록을 만들고 수집기에 `hosts=s15,s2,s6`로 넘긴다. `R`(전체 재시도)를 누르면 다시 읽는다.
- `--hosts a,b`로 목록을 직접 지정할 수 있다. 수집기를 단독으로 돌릴 때(디버깅) `hosts=`가 없으면 `rex.servers()`로 대신한다.
- **`rex hosts check`:** **장애 에피소드당 1회**(ONLINE→OFFLINE 전이 시점)만 실행해 원인(`unreachable` 등)을 OFF 카드에 문장으로 붙인다. 백오프 재시도 실패로 OFFLINE에 다시 들어갈 때는 실행하지 않는다. 사용자가 `r`/`R`을 누르면 1회 더 실행한다. CLI 프로세스 비용(약 44 MB, 일시적) 때문에 주기적으로 돌리지 않는다.
- `~/.config/rex/init.lua` 정적 파싱은 **폐기**했다(런타임 목록과 어긋날 수 있고 Lua 파서를 흉내 내야 한다).
- `~/.ssh/config`는 §4.7 SSH 폴백이 생길 때만 선택적으로 읽는다.
- `config.toml`(선택): 호스트별 `group`, `ignore = true`, 표시 이름, `[hosts.<label>.thresholds]`.

---

## 6. 프로브

### 6.1 원칙
- **목표: 정상 프레임 fork 0회(Phase 1 측정).** `date`, `head`, `grep`, `cat`, `awk`는 모두 fork다. 정상 프레임 경로에서는 `$( )`, `$(< …)`, 파이프 `|`, `<( )`, `( )` 서브셸도 금지한다(모두 숨은 fork). `read -r a b c < /proc/…`, `mapfile -n`(다중 줄), `case`, `printf -v`, `o+=`, `$((…))` 같은 bash builtin만 쓴다. 예외는 저주기 디스크(`timeout 3 df`, 약 30초마다 fork 2회), 드릴다운 `ps`(약 10초마다), probe 시작 시 1회 탐지뿐이다. Phase 1에서 `strace -f -c -e trace=clone,execve`가 원격에 있으면 그것으로, 없으면 `/proc/<pid>/stat`의 자식 수·utime 차이로 fork 수를 검증한다.
- **누적 카운터만 출력하고 델타는 로컬에서 계산한다.** probe 안에서 `sleep`하지 않는다(주기는 `read -t`가 만든다).
- **caps는 1회만 탐지한다.** `nvidia-smi` 유무, GPU 이름(`GI`), `ncpu`, hostname, kernel, bash 버전은 probe 시작 시 정하고 이후에는 다시 확인하지 않는다.
- **원격에 아무것도 설치하지 않는다.** probe 텍스트는 `session.new_block`의 `command` 인자로 매번 전달한다(약 2 KB).
- **probe는 멈추면 안 된다.** 네트워크 마운트·D-state에서 걸릴 수 있는 명령(`df`, `ps`)은 `timeout`으로 감싸고, stderr는 시작 시 `exec 2>/dev/null`로 막아 오류 문자열이 프레임에 섞이지 않게 한다.

### 6.2 Linux (`probe/linux.sh`, bash ≥ 4 필요)
| 메트릭 | 소스 | 계산 |
|---|---|---|
| CPU % | `/proc/stat` `cpu` 행 | `100 × (Δtotal − Δidle_all) / Δtotal`, `idle_all = idle + iowait`. usr/sys/iow/steal도 같은 델타로 계산 |
| ncpu | `cpuN` 행 수 | load/core = `load1 / ncpu` |
| MEM % | `/proc/meminfo` | `1 − MemAvailable / MemTotal`(검증됨). cache = `Buffers + Cached`, swap = `SwapTotal − SwapFree` |
| load, tasks | `/proc/loadavg` | 그대로. 판정은 load/core로만 한다 |
| uptime | `/proc/uptime` | 델타의 시간 기준(§4.3) |
| NET | `/proc/net/dev` | 인터페이스별 출력(가상·`tailscale*` 제외), TUI가 인터페이스별 B/s 델타 후 합산 |
| DISK | `timeout 3 df -lkP -x tmpfs -x devtmpfs -x squashfs -x overlay -x efivarfs` | 15프레임마다. 로컬 FS만(`-l`, 걸린 NFS 회피). `/snap/*`, `/boot/efi`, `/var/lib/docker/*` 제외 |
| GPU | `nvidia-smi -lms 2000` coproc | 프레임마다 `kill -0 "$NVS_PID"`(builtin)로 생존 확인 후 `read -t 0.05 -u ${NVS[0]}`로 쌓인 줄을 논블로킹으로 비운다(0.05는 s15 검증값). 한 번에 2배치가 올 수 있으므로 index별 최신 값만 남긴다. 죽었으면 `G! dead`를 내고 60초에 최대 1회 재시작한다 |
| 코어별, 프로세스 | `/proc/stat` `cpuN`, `timeout 2 ps -eo pid=,user:12=,pcpu=,pmem=,rss=,args= --sort=-pcpu` → builtin `read` 루프로 상위 12줄 | 요청 `d`가 켠 드릴다운 동안만(드릴다운이 열린 호스트 하나). `ps`는 5프레임마다(약 10 s), `head` fork 없음 |

**GPU 비용 근거(실측):** 1회 spawn은 s2(A100 ×1)에서 20–50 ms wall, 약 10 ms CPU, 약 17 MB이고, s15(TITAN Xp ×4)에서 40–50 ms, 10–20 ms CPU, 약 21 MB이다. 두 서버 모두 Persistence Mode가 Disabled라 유휴 GPU에서 NVML 초기화가 더 느려질 수 있다. 장수명 coproc은 10초 뒤 RSS 약 22 MB, 누적 CPU 0 s였다. probe가 끝나면 `trap … EXIT`가 nvidia-smi를 죽인다(s15에서 잔존 0 확인). **coproc 결과는 s15에서만 검증했고 s2는 Phase 1에서 확인한다.** `session.destroy`로 probe가 끝날 때(SIGHUP 경로) trap이 도는지는 미검증이라 `trap … EXIT`에 더해 `trap exit HUP TERM INT`로 신호를 정상 종료로 바꾼다(신호 trap에 kill만 걸면 probe가 끝나지 않고, 중단된 `read`가 타임아웃처럼 보인다).

### 6.3 macOS (`probe/macos.sh`, 백로그, bash 3.2 호환)
현재 대상 호스트에는 macOS 원격이 없으므로 백로그(§13)다. 설계 메모만 남긴다.
macOS 기본 bash는 3.2다. `read -t <정수>`는 있지만 **`coproc`, 소수 `read -t`, `$EPOCHREALTIME`(5.0), `printf '%(%s)T'`(4.2)는 없다.** 그래서 macOS probe는 다음과 같이 만든다.
- lease: `read -t "$lease"`(정수)로 Linux와 같다.
- CPU: macOS에는 `/proc/stat` 같은 누적 카운터 파일이 없다. 프레임마다 `top`/`ps`를 띄우는 대신 **`iostat -n 0 -w <interval>`을 장수명 백그라운드 프로세스로 하나 띄우고**(Linux nvidia-smi coproc과 같은 패턴. `coproc` 대신 `mkfifo` + `exec 3<` + `trap … EXIT`), 쌓인 줄 중 최신 `us sy id` 값만 쓴다. bash 3.2에는 소수 `read -t`가 없어 FIFO를 짧게 비울 수 없다. 그래서 보조 루프가 iostat 줄을 받을 때마다 작은 상태 파일(`$TMPDIR`의 probe 전용 파일, 종료 시 삭제)에 덮어쓰고, 프레임은 그 파일을 builtin `read`로 읽는다.
- MEM: `sysctl -n hw.memsize hw.pagesize`(1회) + `vm_stat`(매 프레임 fork 1회). `used = (active + wired + compressor) × pagesize`.
- load: `sysctl -n vm.loadavg`(fork 1회). NET: `netstat -ibn`(`$4 ~ /Link/`, lo 제외, 5프레임마다). 시간 기준: `U` 대신 `sysctl -n kern.boottime`(1회)과 정수 초.
- GPU(Apple Silicon): `ioreg -rc IOAccelerator -d 1`의 `Device Utilization %`를 15프레임마다 1회(sudo 불필요).
- macOS 프레임은 fork가 2–3회 든다. 목표는 프레임당 CPU 10 ms 이하다.
- OS 분기: 수집기가 `server.version`의 플랫폼 필드(이름은 Phase 1에서 확인, §2.3)를 보고 어떤 probe를 보낼지 고른다.

### 6.4 bash 요구와 확인
- dash(`/bin/sh`)는 `read -t`가 없다("Illegal option -t"). 그래서 probe는 항상 `bash -c`로 실행한다. 원격 3대 모두 `/usr/bin/bash`가 있다. 원격 bash 버전은 아직 기록하지 않았다(Phase 1, 첫 프레임의 `I` 줄).
- Linux probe는 bash ≥ 4(`coproc`, 소수 `read -t`)를 요구한다. `coproc`은 bash ≥ 4 키워드라 bash 3.x는 감싼 `if` 블록을 파싱하다 실패할 수 있다. 그래서 coproc 구간은 `eval` 문자열로 감싸고(§4.2), 소수 `read -t`가 필요한 GPU 드레인도 `BASH_VERSINFO`로 막는다. 수집기는 첫 프레임 `I` 줄의 bash 버전으로 GPU 지원 여부를 판단한다.

### 6.5 bash가 없는 호스트 폴백: 수명 제한 push 루프 (백로그)
**감지:** `options:{shell:"none", command:["bash",…]}`에서 bash가 없을 때 `new_block`이 오류를 내는지는 알 수 없다. 블록이 만들어지고 프로세스가 바로 끝날 가능성이 더 높다. 그래서 bash 부재는 "첫 프레임 전에 블록이 사라지는 일이 2회 연속"으로 감지한다(무한 재생성 방지). 그때 아래 push 폴백으로 바꾼다.
```sh
i=0; while [ $i -lt $MAX ]; do printf '\033[H\033[2J\033[3J'; <probe>; printf 'END %s\n' $i; i=$((i+1)); sleep $INTERVAL; done
```
`MAX = 30`(2초 간격이면 1분)이다. 블록이 수명을 다해 사라지면 수집기가 새로 만든다. 수집기가 죽어도 원격 루프는 최대 1분 안에 끝난다. 이 모드에서는 pause해도 남은 수명만큼 원격 부하가 남고, 그 사실을 카드에 `push · bounded`로 표시한다. 현재 대상 호스트에는 필요 없으므로 감지 로직만 Phase 1에 넣고(카드에 `no bash` OFF 원인 표시), push 루프는 백로그다.

---

## 7. 상태 머신과 오류 처리

두 층으로 나눈다. **링크 상태**는 수집기가 정하고 이벤트로 보낸다. **건강 상태**는 TUI가 링크 상태, 프레임 나이, 임계치로 정한다.

**OFF의 단일 정의:** 연속 3회 **실패**하면 OFFLINE이다. 실패는 (a) 호출 실패(타임아웃, `(nil, err)`, pcall 예외)와 (b) 걸린 probe를 재생성한 것(같은 `END N`이 3틱 연속)이다. lease 만료로 인한 블록 소멸과 `END` 없는 화면은 실패로 세지 않고 블록만 다시 만든다. 이 정의를 §7.1, §7.2, §10.6, 목업 이벤트(`no reply ×3 OFF`)가 함께 쓴다.

### 7.1 링크 상태 (수집기)
```mermaid
stateDiagram-v2
    [*] --> CONNECTING
    CONNECTING --> ONLINE: 새 END N 프레임 수신
    ONLINE --> ONLINE: 새 프레임 (fails = 0)
    ONLINE --> CONNECTING: 블록 소멸(실패 아님) 또는 걸린 probe(실패) → 블록 재생성
    ONLINE --> OFFLINE: 연속 3회 실패
    CONNECTING --> OFFLINE: 연속 3회 실패
    OFFLINE --> CONNECTING: 백오프 만료 (2→4→8→16→32→60 s) 또는 r/R
    ONLINE --> PAUSED: ctl.paused (poke 중단 + session.destroy, 원격 0)
    PAUSED --> CONNECTING: 재개 (RESUMING 표시)
```
백오프 재시도가 실패해 OFFLINE에 다시 들어가는 것은 같은 장애 에피소드다(`rex hosts check`를 다시 돌리지 않는다, §5).

### 7.2 Rex 오류 → 전이 매핑
| 관측 | 의미 | 처리 |
|---|---|---|
| `call`이 `(nil, err)`를 반환, 타임아웃, pcall 예외 | 연결 끊김, 서버 재시작, 네트워크 | 그 호스트만 `fails++` 하고 다음 호스트로 넘어간다(§4.1). 3회면 OFFLINE + 백오프. `rex.server(h)` 핸들을 버리고 다시 얻는다 |
| `409 conflict: stream is not attached to session` | 연결이 새로 맺어져 attach가 풀림 | 호출당 1회만 `session.attach` 후 재시도한다(실패로 세지 않음). 재시도도 409면 `fails++` |
| `format` 결과에 `END N`이 없음 | probe가 아직 첫 프레임 전이거나 그리는 중 | 이번 틱은 건너뛴다. 실패로 세지 않는다 |
| 같은 `END N` 반복 | probe가 느리거나 걸림(`df`, `ps`, D-state) | 프레임을 내보내지 않는다. 2틱이면 TUI가 STALE. **3틱 연속이면 걸린 probe로 보고** 그 세션을 통째로 `session.destroy`하고 새 세션·블록을 만든다(`fails++`) |
| `describe_block` → `null`, 또는 `block.*`가 not found | lease 만료로 probe가 끝남 | `new_block`으로 다시 만든다(세션은 유지, 실패 아님) |
| 첫 프레임 전 블록 소멸 2회 연속 | bash 없음(또는 probe 즉시 종료) | 재생성 중단, OFF 원인 `no bash`. push 폴백은 백로그(§6.5) |
| `session.*` not found, 또는 재시작 후 복원된 세션(블록 상태 불명) | 원격 서버 재시작 | 새 세션을 만든다(CONNECTING). 복원된 옛 세션은 GC 규칙 2가 처리한다 |
| CONNECTING 진입 | | `server.version`을 다시 부른다. rev가 바뀌었으면(제자리 업그레이드) `meta` 이벤트를 내고 capability(예: `format` 인자)를 초기화한다 |
| ONLINE→OFFLINE 전이 | | TUI가 `rex hosts check`를 에피소드당 1회 실행해 원인 문장을 붙인다(§5) |

### 7.3 건강 상태 (TUI)
| 상태 | 조건 |
|---|---|
| CONNECTING / RESUMING | 링크 CONNECTING (첫 프레임 전). warm start 값이 있으면 dim으로 보여 준다 |
| OK / WARN / CRIT | 링크 ONLINE이고 프레임 나이가 2틱 이하. 등급은 §10.6 임계치와 히스테리시스로 정한다 |
| STALE | 링크 ONLINE인데 새 프레임 없이 2틱(약 4 s)이 지남. 값은 `dim`, 오로라는 멈춤. 3틱이면 수집기가 probe를 재생성한다 |
| OFF | 링크 OFFLINE |
| PAUSED | 사용자 일시정지 |

이전 판의 `DEGRADED`는 폐기한다. 높은 RTT는 카드 footer의 rtt 값(`format` 호출 왕복)으로 보여 주고, 프레임 지연은 STALE이 맡는다.

---

## 8. 자원 예산

### 8.1 실측값 (2026-12-10)
| 항목 | 값 |
|---|---|
| 수집기(push-loop PoC, 3대, 2 s, 틱당 RPC 1개, poke 없음) | 프로세스 1개, RSS 약 46 MB, CPU 6초 동안 user 0.02 s |
| (기각) CLI per tick `rex -S h capture` | 1회 70–80 ms wall, 약 10 ms CPU, **매번 약 44 MB 새 프로세스** |
| (기각) nvidia-smi per tick | 1회 20–50 ms wall, 10–20 ms CPU, 17–21 MB |
| nvidia-smi `-lms 2000` coproc (s15) | RSS 약 22 MB, 10초 동안 누적 CPU 0 s, lease 만료로 probe가 끝날 때 함께 종료 |
| lease 만료 시 원격 | probe·블록 소멸, nvidia-smi 잔존 0(s15) → 원격 부하 0. **`session.destroy`(pause·종료 경로)로 probe·nvidia-smi가 끝나는지는 미검증**(Phase 1) |

### 8.2 목표 (구현 후 실측으로 확인)
| 항목 | 목표 | 측정 방법 |
|---|---|---|
| TUI RSS | < 15 MB (release) | `ps -o rss`. **실측(2026-12-10 맥북, 3대):** 약 3.5–4 MB |
| TUI CPU | 60초 평균 < 0.5% (1코어 기준, 3대, 120×35) | `ps -o time` 차이. **실측:** 61초에 0.33 s, 약 0.54%(Rex 블록 기본 크기, 목표 약간 초과) |
| lease 수집기 RSS/CPU | ≤ 50 MB, 평균 < 0.5% | **실측(2026-12-10 맥북, 2ee8364 pull 루프, 3대, 2 s):** RSS 약 45–46 MB, 61초에 CPU 0.20 s(약 0.33%) |
| 원격 probe CPU/프레임 | Linux ≤ 2 ms, fork 0회 (df/ps 프레임 제외) | **미측정**: Phase 1에서 `/proc/<pid>/stat` utime 차이와 fork 수(§6.1)로 측정 |
| 원격 RSS | bash 약 4 MB + (GPU 호스트) nvidia-smi 약 22 MB | Phase 1 |
| 네트워크 | 호스트당 틱마다 `format` 1개 + `max(1, ⌊lease / (2 × interval)⌋)`틱마다 keepalive paste 1개(기본값에서는 매 틱, 즉 RPC 2개). 프레임 텍스트는 약 0.4–1 KB(GPU 4장 포함) → **추정** 호스트당 약 0.5 KB/s | **미측정**: Phase 1 |
| draw 수 | idle 60초 ≤ 31(motion off), 기본 모드 평균 ≤ 3 fps, 상한 15 fps | 내부 카운터 |
| 렌더 비용 | 3대, 120×35, 1,000프레임 p99 < 2 ms | `--bench-render` |
| 메모리(링버퍼) | 3대 × 6시리즈 × 450샘플 × 4 B ≈ 32 KB | |

### 8.3 적응형 주기와 절전
| 상황 | 동작 |
|---|---|
| 기본 | 2 s 간격(fast metrics: CPU, MEM, load, NET, GPU 최신 값) |
| 느린 메트릭 | DISK는 15프레임마다(약 30 s). GPU는 coproc `-lms 2000`(config로 5000까지) |
| 드릴다운 | 선택된 호스트 하나만 `d` 요청(코어별 매 프레임 + `ps` 5프레임마다). 닫으면 `n` 요청. 다른 호스트는 그대로 |
| 터미널 포커스 잃음(`FocusLost`) | **수집은 같은 간격으로 계속한다**(링버퍼 해상도 유지). draw와 트윈만 멈추고 `FocusGained`에서 한 번 그린다. interval·lease는 암묵적으로 바꾸지 않는다. 원격을 멈추는 것은 `p`뿐이다 |
| 일시정지 `p` | 수집기가 poke를 멈추고 자기 세션을 destroy한다. 원격 0, 수집기는 5초마다 ctl만 읽는다 |
| 30대 이상(백로그) | 간격 하한 3 s 권장. 같은 틱의 호스트 호출은 순차이므로 한 틱이 간격을 넘으면 다음 틱을 건너뛴다(겹침 금지). 느린 호스트는 느린 레인(§4.1) |
| 렌더 | 변화가 없으면 draw하지 않는다. 한 틱의 프레임은 수집기의 `tick` 이벤트에서 한 번 그린다(§4.4). 15 fps 상한(§10.9) |

---

## 9. 호환성

### 9.1 api revision 매트릭스
| 위치 | Rex 버전 | api rev | 상태 |
|---|---|---|---|
| 로컬 클라이언트 | 1.0.1 | 31 | 수집기와 TUI가 도는 곳 |
| s15 | 1.0.2-preview.2 (preview 채널) | 37 | lease probe PoC 재검증 완료 |
| s2, s6 | 1.0.2-preview.2 (이전 0.1.0-preview.23, rev 19) | 37 | 2026-12-10 업그레이드, 세션 복구 확인 |

- rex-monitor는 **혼합 함대(19/31/37)를 정상 상태로 가정한다.** §2.3 "검증됨" 표 밖의 API·인자를 새로 쓰려면 rev 19와 37에서 먼저 확인해야 한다(지금 미검증 항목은 §13 Phase 1 체크리스트).
- 버전과 rev는 카드 footer와 드릴다운 헤더에 **정보로만** 표시한다. "upgrade" 버튼이나 권유 문구는 두지 않는다.
- rev별 분기가 필요해지면 `server.version`의 api revision 필드로 기능 플래그를 정한다(현재는 필요 없음). 인자 지원 여부(`unwrap`/`trim`)는 rev가 아니라 호출 결과로 호스트별 capability에 기록한다.

### 9.2 원격 업그레이드는 운영 단계다
- 사용자는 원격을 최신 Rex로 올리길 원한다. 업그레이드는 `install.sh --user` 후 `systemctl --user restart rex.service`다. **사용자(user) Rex 서버를 재시작하면 그 서버 세션 안에서 돌던 프로그램이 종료된다**(공식 문서 기준, live upgrade나 handoff 없음).
- s15는 2026-12-10에 사용자 승인으로 업그레이드했다. 세션 목록은 약 60초 뒤 복원되었다(그 안의 프로그램은 재시작이 필요했다). 복원된 `rex-monitor` 세션의 블록 상태는 확인하지 않았다(§13 Phase 1).
- **s2·s6도 2026-12-10 사용자 승인으로 rev 37로 업그레이드했다.** 세션(`silent-harbour`, `twilight-savanna`)은 복구됐다. 이후 업그레이드도 실행 중 프로그램을 끝내므로 사용자가 정한다.
- 이 계획의 어떤 단계도 원격 업그레이드에 의존하지 않는다. rex-monitor는 업그레이드를 실행하거나 권하지 않는다.

---

## 10. UX — "Fleet Aurora"

> 사용자 요구: "TUI 중에 가장 예쁘게, 누가 봐도 '와, 진짜 쓰고 싶다'고 느낄 정도로." 그리고 가볍게.
> 세 디자인 안(Dense Pro / Calm Elegant / Fleet Cards)을 평가해 합쳤다. **Fleet Cards를 뼈대로** 쓰고, Dense Pro의 **질감**(value-ramp braille, 1/8 게이지, 15 fps 상한)과 Calm Elegant의 **절제**(평소엔 차가운 색, 주의가 필요할 때만 따뜻한 색, 문장형 이벤트, 마우스 기본 off)를 얹었다. 어두운 바다 위에 낮은 청록빛이 깔려 있고, 뜨거운 곳만 호박색과 장밋빛으로 타오르는 화면이다.
> 목업의 실측값: s15 메모리 63.5/251.8 GiB(25%), load `6.18 5.01 4.78`, 태스크 `7/5729`, 호스트별 Rex 버전·rev, s15·s2의 GPU 구성. s6의 GPU 구성은 미확인이라(첫 Phase 1 프레임으로 채움) 목업에서는 GPU가 없는 경우의 배치 예시로만 쓴다. 나머지는 예시다. **`†`는 아직 만들지 않은 프로브에서 오는 값**이고 실제 화면에는 표시하지 않는다(프로브가 없으면 그 행을 그리지 않는다). 목업은 단색이고 색은 §10.7 규칙을 따른다.

### 10.1 왜 "와"가 나오는가
1. **큰 숫자가 먼저 보인다.** 카드마다 CPU%와 MEM%가 3행 세그먼트 숫자(`▀▄█`)로 박혀 있어 3초 안에 "어디가, 얼마나"를 읽는다.
2. **오로라 그래프.** 큰 숫자 아래 2행 braille 영역 차트(셀당 2×4점, 34칸 = 68샘플 ≈ 2분 16초). 셀 색은 **그 지점의 값**으로 정한다. 낮은 언덕은 깊은 청록으로 가라앉고 스파이크 끝만 호박색에서 장밋빛으로 탄다.
3. **평소엔 조용하다.** 정상 화면은 무채색 텍스트와 차가운 청록뿐이다. 호박색이 보이면 진짜 봐야 할 일이다.
4. **PULSE.** 하단의 호스트×시간 히트스트립. 여러 호스트가 동시에 튀는 패턴이 한 장의 그림으로 보인다.
5. **한 번만 숨 쉬는 상태 변화.** 상태가 바뀔 때만 카드 테두리가 600 ms 동안 한 번 밝아졌다 가라앉는다. 깜빡임과 루프 애니메이션은 없다.
6. **Zoom.** `⏎`를 누르면 카드 외곽선이 200 ms 동안 화면 전체로 펼쳐지며 드릴다운이 열린다.
7. **가벼움을 보여 준다.** EVENTS 아래에 `collector 1 proc · 46 MB`, `transport rex lease · 0 ssh`, `tui frames 0.5/s · idle`을 표시한다. "이렇게 예쁜데 이렇게 가볍다고?"가 두 번째 와우 포인트다. 숫자는 하드코딩하지 않는다. TUI가 자기 RSS와 수집기 자식의 RSS를 10초마다 fork 없이 읽고(macOS `proc_pidinfo`, Linux `/proc/<pid>/status`), frames/s는 내부 10초 이동 카운터다. 원격 비용(`probe ≤N ms/frame`)은 Phase 1에서 측정한 뒤에만 표시하고, 없으면 그 행을 뺀다.
8. **열자마자 차 있다.** warm start(§3.1) 덕분에 `ctrl+b>m`으로 레이어를 열면 첫 draw부터 오로라와 PULSE가 지난 15분의 기록으로 차 있다(dim + `╳` 끊김 표식). 라이브 CPU 값은 빠른 시작(§4.1)으로 2초 안에 붙는다.

### 10.2 화면 문법
```
헤더 1행   ◆ rex·monitor │ 호스트 수 · 상태별 카운트(글리프+단어) │ fleet cpu/mem          ● live · 2s · 마지막 틱 시각
배너 0–1행  CRIT 또는 OFF가 있을 때만(헤더 아래 빈 줄을 대신함)
본문       카드 그리드(밀도 티어) 또는 드릴다운
보조 패널   PULSE + EVENTS(남는 높이가 있을 때만)
푸터 1행   현재 화면에서 유효한 키만
```
- 헤더 시각은 **마지막 데이터 틱 시각**이다. 초 단위로 도는 시계가 아니다(시계 때문에 깨어나지 않는다).
- 정렬 기본값은 **alerts**: CRIT → OFF → STALE → WARN → OK, **등급으로만** 정렬한다. 같은 등급 안에서는 안정된 순서(config 순서, 그다음 이름)를 지킨다. 위치는 등급이 바뀔 때만 바뀌고, 그 이동은 전이 glow와 함께 일어난다. 선택은 칸이 아니라 호스트를 따라간다. `s`로 고르는 `cpu` 정렬은 라이브지만 최대 10초에 1번만 다시 정렬한다. 이상 호스트가 항상 왼쪽 위에 온다.

### 10.3 밀도 티어
| 티어 | 셀 (w×h) | 내용 | 선택 조건 |
|---|---|---|---|
| Full | 38×14 | 큰 숫자 2개, 2행 오로라, usr/sys/iow, MEM 1/8 게이지, LOAD + load/core, GPU, NET/DISK, rex 버전·rev·rtt | 들어가면 항상 |
| Compact | 26×8 | 큰 CPU 숫자, MEM %·게이지·GiB, 1행 블록 스파크, load/core, rev·rtt | Full이 안 들어갈 때 |
| List | 폭 전체×1 (남는 높이가 있으면 호스트당 4행) | 표 + 2행 오로라 | 폭 < 78 (플로팅 레이어 84% 등) 또는 Compact가 안 들어갈 때 |
| Mini / Micro | 24×3 / 24×1 | 상태 바 `▌`, 스파크, c/m % | **백로그**(호스트가 많아질 때, §13) |

`pick_tier(n, avail)`: 폭 < 78이면 List. 아니면 Full → Compact 순서로, 각 티어에서 열 수 `c`를 `min(cols, n)`부터 1까지 내려가며 `ceil(n / c) × h ≤ height`**이고** (`n ≤ c` 또는 `n % c == 0` 또는 `n > 4`)인 첫 조합을 고른다. 둘 다 안 되면 List다. 3대라면 한 행에 3개 또는 한 열에 3개(높이가 되면 Full/Compact를 세로로 쌓음)이고, **2+1 배치는 절대 나오지 않는다**(셋째 카드가 고아처럼 보임). 검산: 3대 @120×35 → Full 3열, 3대 @80×24 → Compact 3열(26+1+26+1+26 = 80), 3대 @67×20 → List(4행), 3대 @100×40 → Full 2+1 대신 Compact 3열, 3대 @90×45 → Full 1열×3(본문 높이 45 − 3 = 42 = 14×3). `v`로 수동 순환한다.

**List는 남는 높이를 쓴다.** `h ≥ 4 + n × 4`이면 호스트마다 4행을 쓴다. 1행은 지금의 List 행, 2–3행은 폭 전체 2행 오로라 braille(cpu, ramp 색, `2 × (w − 8)`샘플), 4행은 간격이다. 남는 4행 이상은 EVENTS에 준다.

**최소 크기.** 20×5보다 작으면 가운데에 `rex·monitor: terminal too small` 한 줄만 그린다. 리사이즈 때는 진행 중인 Rect 트윈을 모두 즉시 취소한다.

### 10.4 목업

**Overview — 120×35, 3대 (Full).** s2는 CPU 87%(≥ 75)라 WARN이고 선택 상태다. s6은 GPU 행이 없는 경우의 예시다(실제 구성 미확인). 그러면 NET 행이 올라간다.

```text
 ◆ rex·monitor  │  3 hosts  ● 2 ok  ▲ 1 warn  ■ 0 crit  ○ 0 off  │  fleet cpu 59%  mem 40%       ● live · 2s · 14:32:06 
                                                                                                                        
 ╭─ ▸ s2 ──────────────────── ▲ WARN ─╮  ╭─ s6 ──────────────────────── ● OK ─╮  ╭─ s15 ─────────────────────── ● OK ─╮ 
 │ CPU               MEM              │  │ CPU               MEM              │  │ CPU               MEM              │ 
 │ █▀█ ▀▀█           ▀▀█ █▀█          │  │ █▀▀ █ █           ▀▀█ ▀▀█          │  │ ▀▀█ ▀▀█           ▀▀█ █▀▀          │ 
 │ █▀█   █             █ █▀█          │  │ ▀▀█ ▀▀█            ▀█  ▀█          │  │  ▀█   █           █▀▀ ▀▀█          │ 
 │ ▀▀▀   ▀ %           ▀ ▀▀▀ %        │  │ ▀▀▀   ▀ %         ▀▀▀ ▀▀▀ %        │  │ ▀▀▀   ▀ %         ▀▀▀ ▀▀▀ %        │ 
 │ ⣿⣦⣶⣷⣾⣷⣶⣾⣿⣷⣄⣄⣠⣶⣄⣀⣠⣦⣾⣿⣿⣿⣷⣿⣿⣿⣿⣿⣿⣿⣿⣶⣶⣶ │  │ ⣀⣀⠀⢀⢀⢀⣀⣀⢀⣀⣀⣄⢀⣀⠀⠀⣀⠀⢀⣤⣤⣴⣄⣀⡀⣀⠀⠀⠀⠀⠀⠀⠀⠀ │  │ ⠀⠀⠀⠀⢀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⢀⢀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀ │ 
 │ ⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿ │  │ ⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣷⣷⣾⣷⣷⣾⣿ │  │ ⣷⣶⣷⣾⣿⣿⣷⣦⣾⣿⣿⣶⣦⣤⣶⣷⣿⣿⣷⣴⣿⣶⣷⣤⣴⣶⣦⣶⣤⣦⣶⣦⣾⣶ │ 
 │ usr 79 sys 6 iow 2       2m ┄┄ now │  │ usr 47 sys 5 iow 2       2m ┄┄ now │  │ usr 31 sys 4 iow 2       2m ┄┄ now │ 
 │ MEM ▕████████████▌   ▏ 98.1/125.8G │  │ MEM ▕█████▎          ▏ 41.5/125.8G │  │ MEM ▕████            ▏ 63.5/251.8G │ 
 │ LOAD 14.60 13.90 12.20     0.46/c† │  │ LOAD 11.20 10.80 10.10     0.23/c† │  │ LOAD 6.18 5.01 4.78        0.10/c† │ 
 │ GPU† 1× A100  96%    vram 71/80G   │  │ NET† ↓3.4M  ↑0.9M   DISK† / 22%    │  │ GPU† 4×  ▅▃▆▁  46%   vram 31/48G   │ 
 │ NET† ↓48.0M ↑2.1M  DISK† / 44%     │  │                                    │  │ NET† ↓12.4M ↑3.1M  DISK† / 61%     │ 
 │ rex 0.1.0-p23 · rev 19 · 41 ms     │  │ rex 0.1.0-p23 · rev 19 · 44 ms     │  │ rex 1.0.2-p2 · rev 37 · 38 ms      │ 
 ╰────────────────────────────────────╯  ╰────────────────────────────────────╯  ╰────────────────────────────────────╯ 
                                                                                                                        
 ╭─ PULSE ──────────────────────────────────────────── last 2m · 60 samples ─╮ ╭─ EVENTS ───────────────────── a ack ─╮ 
 │ cpu                                                                       │ │ 14:32:01 ▲ s2   cpu 87% ≥ 75%  WARN  │ 
 │ s2   ██▓▓█▓█▓█▓███████▓▓██▓█████▓▓▓▓▓▓▓▓▓▓▓▓█▓▓▒▓▒▓▒▓▒▒▓▒▒▒▒▒▓▒▒▓     87% │ │ 14:31:47 · s2   cpu ≥ 75% 1st tick   │ 
 │ s6   ▒░░░░░▒░░░░▒░░░░▒▒▒▒▒▓▒▓▓▓▒▓▒▒▒▒▒▒▒░░░░░░░░░▒▒▒▒▒░░░░░▒▒▒▒▒▒     54% │ │ 14:29:40 ● s6   back online · 44ms   │ 
 │ s15  ░░░░░░░░░░░░▒░░░▒░░░▒░░░░░░░░░░░░░░░░░░░░░▒▒░░░░░░░░░░░░░░░░     37% │ │ 14:29:28 ◐ s6   no frame 4s  STALE   │ 
 │                                                                           │ │ 14:12:08 ● s15  online · rev 37      │ 
 │ mem                                                                       │ │ 14:12:08 ● s2   online · rev 19      │ 
 │ s2   ▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▒▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓     78% │ │ 14:12:07 ● s6   online · rev 19      │ 
 │ s6   ░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░     33% │ │                                      │ 
 │ s15  ░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░     25% │ │                                      │ 
 │                                                                           │ │                                      │ 
 │ load/core†                                                                │ │ ┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄ │ 
 │ s2   ░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░    0.46 │ │ collector             1 proc · 46 MB │ 
 │ s6   ░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░    0.23 │ │ transport          rex lease · 0 ssh │ 
 │ s15   ░       ░░░ ░░░░ ░░ ░░░░        ░    ░░░░░░░░░░░░░░░░   ░░░    0.10 │ │ tui              frames 0.5/s · idle │ 
 │      -2m                                                      now         │ │                                      │ 
 ╰───────────────────────────────────────────────────────────────────────────╯ ╰──────────────────────────────────────╯ 
 ←↑↓→ move  ⏎ zoom  o new shell  s sort:alerts  / filter  v density:auto  p pause  ? help  q quit                       
```

색 메모: 선택 카드 테두리는 `accent`(바이올렛)와 `▸`, 비선택은 `faint`, WARN/CRIT 카드는 테두리가 상태색이다. s2의 큰 숫자 `87`은 `warn`, 나머지 OK 값은 `fg`다. 오로라·게이지·PULSE는 모두 하나의 ramp(§10.7)로 칠한다. 그래서 s15·s6은 거의 청록이고 s2만 호박색, 90% 넘는 꼭대기만 장밋빛이다.

**Overview — 80×24, 3대 (Compact).** 1행 시계열은 블록 스파크(8단계)를 쓴다. 규칙: **2행 이상 시계열 = braille, 1행 = 블록.** 가장 큰 요소인 CPU 숫자에 라벨이 없지 않도록 카드 테두리 왼쪽 위에 `CPU`를 `dim`으로 둔다.

```text
 ◆ rex·monitor │ ● 2  ▲ 1  ■ 0  ○ 0 │ cpu 59% mem 40%           ● live 2s 14:32 
                                                                                
╭ CPU ─ ▸ s2 ─── ▲ WARN ─╮ ╭ CPU ─ s6 ─────── ● OK ─╮ ╭ CPU ─ s15 ────── ● OK ─╮
│ █▀█ ▀▀█    MEM     78% │ │ █▀▀ █ █    MEM     33% │ │ ▀▀█ ▀▀█    MEM     25% │
│ █▀█   █    ████████▋   │ │ ▀▀█ ▀▀█    ███▋        │ │  ▀█   █    ██▊         │
│ ▀▀▀   ▀ %      98/126G │ │ ▀▀▀   ▀ %      42/126G │ │ ▀▀▀   ▀ %      64/252G │
│ ▇█▇▇▆▇▆▇▆▇▆▆▇▆▆▆▆▆▇▆▆▇ │ │ ▄▃▃▄▄▄▅▅▅▅▅▄▄▄▄▄▅▅▆▆▆▅ │ │ ▃▃▄▄▅▅▄▄▄▄▄▃▃▄▃▄▄▄▃▄▄▃ │
│ ld 14.60       0.46/c† │ │ ld 11.20       0.23/c† │ │ ld 6.18        0.10/c† │
│ rev 19           41 ms │ │ rev 19           44 ms │ │ rev 37           38 ms │
╰────────────────────────╯ ╰────────────────────────╯ ╰────────────────────────╯
                                                                                
╭─ PULSE · EVENTS ────────────────────────────────────────────────── last 40s ─╮
│                                                                              │
│ s2  cpu ▓▓▒▓▒▓▒▓▒▒▓▒▒▒▒▒▓▒▒▓  87%   mem ▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓  78%            │
│ s6  cpu ░░░░▒▒▒▒▒░░░░░▒▒▒▒▒▒  54%   mem ░░░░░░░░░░░░░░░░░░░░  33%            │
│ s15 cpu ░░▒▒░░░░░░░░░░░░░░░░  37%   mem ░░░░░░░░░░░░░░░░░░░░  25%            │
│                                                                              │
│ 14:32:01 ▲ s2  cpu 87% ≥ 75% WARN                                            │
│ 14:29:40 ● s6  back online · 44ms                                            │
│ 14:29:28 ◐ s6  no frame 4s STALE                                             │
│ 14:12:08 ● s15 online · rex 1.0.2-p2 · rev 37                                │
│ 14:12:08 ● s2  online · rex 0.1.0-p23 · rev 19                               │
╰──────────────────────────────────────────────────────────────────────────────╯
 ←↑↓→ move ⏎ zoom o shell / filter s sort v density p pause ? help q quit       
```

**List — 67×20 (플로팅 레이어, 폭 < 78, 남는 높이 사용).** 호스트마다 4행: 현재 값 1행 + 폭 전체 2행 오로라 + 간격. OFF 호스트의 오로라는 `off` 색 ghost이고 `╳`에서 끊긴다. 백오프 대기 중에는 스피너 없이 정적 `↻ retry in 8s`를 쓴다.

```text
 ◆ rex·monitor  ■ 1 crit  ○ 1 off  ● 1 ok               ● live · 2s
 ───────────────────────────────────────────────────────────────── 
 ■ s2    cpu 87%   mem 94% ▕███████▌▏  ld/c 0.46†   rev 19  41ms   
       ⣿⣦⣶⣷⣾⣷⣶⣾⣿⣷⣄⣄⣠⣶⣄⣀⣠⣦⣾⣿⣿⣿⣷⣿⣿⣿⣿⣿⣿⣿⣿⣶⣶⣶⣷⣾⣿⣿⣷⣶⣦⣶⣷⣾⣿⣿⣿⣷⣶⣦⣤⣶⣾⣿⣿⣿⣷⣿⣿ 
       ⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿ 
                                                                   
 ○ s6    offline 2m14s · was cpu 54% mem 33%       ↻ retry in 8s   
       ⣀⣀⠀⢀⢀⢀⣀⣀⢀⣀⣀⣄⢀⣀⠀⠀⣀⠀⢀⣤⣤⣴⣄⣀⡀⣀⠀⠀⣀⣀⢀⣀⣀⣄⢀⣀⠀⠀⣀⠀⢀⣤⣤⣴⣄⣀⡀⣀╳           
       ⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣷⣷⣾⣷⣷⣾⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣷╳            
                                                                   
 ● s15   cpu 37%   mem 25% ▕██      ▏  ld/c 0.10†   rev 37  38ms   
       ⠀⠀⠀⠀⢀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⢀⢀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⢀⠀⠀⠀⠀⠀⠀⠀⠀⠀⢀⢀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀ 
       ⣷⣶⣷⣾⣿⣿⣷⣦⣾⣿⣿⣶⣦⣤⣶⣷⣿⣿⣷⣴⣿⣶⣷⣤⣴⣶⣦⣶⣤⣦⣶⣦⣾⣶⣷⣶⣷⣾⣿⣿⣷⣦⣾⣿⣿⣶⣦⣤⣶⣷⣿⣿⣷⣴⣿⣶⣷⣤⣴ 
                                                                   
 ─ EVENTS ───────────────────────────────────────────────────────  
 14:32:01 ■ s2   mem 94% ≥ 90%  CRIT                               
 14:30:00 ○ s6   no reply ×3  OFF · rex hosts check: unreachable   
 14:12:08 ● s15  online · rex 1.0.2-p2 · rev 37                    
 ───────────────────────────────────────────────────────────────── 
 ↑↓ move  ⏎ zoom  o shell  a ack  esc close  ? help  q quit        
```

**Drill-down (Zoom) — 120×35, s15.** 9행 오로라 차트(160샘플 = 5분 20초)에 75/90 기준선(`┄`)을 그린다. 셀 색은 `ramp(min(열의 값, 행의 상단 %))`라서 기둥의 아래는 청록이고 꼭대기만 뜨겁다. `z`로 창을 2m → 5m → 15m으로 바꾼다(링버퍼 450샘플). 프로세스 표는 **읽기 전용**이고, GPU 값은 nvidia-smi coproc에서 온다는 사실을 패널에 표시한다.

```text
 ◆ rex·monitor  ›  s15  ● OK   linux_amd64 · rex 1.0.2-preview.2 · api rev 37 · rtt 38 ms              ‹ s6 │ s2 ›  tab 
                                                                                                                        
 ╭─ CPU · 5m ──────────────────────────────────────────────────── 2 s/sample · 160 pts ─╮ ╭─ NOW ───────────────── 2s ─╮
 │ 37.2%   usr 31.2  sys 4.9  iow 2.1  steal 0.0                   ┄ 75 warn  ┄ 90 crit │ │                            │
 │  90┤┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄ │ │  ▀▀█ ▀▀█                   │
 │     ⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀ │ │   ▀█   █                   │
 │  75┤┄┄┄┄┄┄┄┄┄┄┄┄⢀⣦┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄⣀┄┄┄┄┄┄┄┄┄┄┄ │ │  ▀▀▀   ▀ %                 │
 │     ⠀⠀⠀⠀⠀⠀⠀⢀⠀⠀⠀⢀⣾⣿⡇⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⢀⢀⡇⡆⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⢀⣷⣿⢰⡆⠀⠀⠀⣆⠀⠀⠀⠀⠀ │ │                            │
 │  50┤⢠⠀⣾⡀⠀⢀⠀⢸⢸⢠⢸⣿⣿⣿⣧⠀⠀⠀⠀⠀⠀⠀⠀⡀⡀⣷⡄⠀⠀⠀⠀⠀⠀⠀⠀⠀⡀⠀⡀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⣼⣼⣿⣿⠀⠀⠀⠀⠀⠀⠀⠀⢠⣀⣀⡆⡆⣼⣿⣿⣾⣧⠀⠀⣸⣿⡆⠀⠀⠀⠀ │ │ usr                 31.2 % │
 │     ⣿⣿⣿⣿⢰⣼⡆⣿⣿⣿⣾⣿⣿⣿⣿⡆⢀⠀⠀⠀⠀⠀⠀⣿⣿⣿⣧⡀⠀⠀⠀⢀⠀⠀⢠⣷⣧⢠⣷⠀⠀⡄⠀⢀⡄⠀⢀⡇⣠⣿⣿⣿⣿⣴⢀⠀⠀⠀⡇⠀⢀⣿⣿⣿⣿⣧⣿⣿⣿⣿⣿⡄⣰⣿⣿⣧⡄⣆⠀⢀ │ │ sys                  4.9 % │
 │  25┤⣿⣿⣿⣿⣾⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣧⣸⣾⣇⡄⠀⠀⣿⣿⣿⣿⣿⡇⢠⣿⠀⣸⣰⣄⣿⣿⣿⣼⣿⣷⢠⣇⡆⢸⣿⠀⣾⣿⣿⣿⣿⣿⣿⣿⣼⡆⡆⣸⣿⣆⢸⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣧⣿⣿⣿⣿⣿⣿⠀⣸ │ │ iowait               2.1 % │
 │     ⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣧⢸⣠⣿⣿⣿⣿⣿⣿⣼⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣷⣿⣿⣿⣿⣿⣿⣿⣿⣿⣷⣧⣿⣿⣿⣾⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣷⣿ │ │                            │
 │   0┤⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣾⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿ │ │ load        6.18 5.01 4.78 │
 │     -5m20s                                                                       now │ │ tasks         7 run / 5729 │
 │     peak 5m 71%   avg 5m 37%                                      z  2m · [5m] · 15m │ │                            │
 ╰──────────────────────────────────────────────────────────────────────────────────────╯ ╰────────────────────────────╯
 ╭─ CORES† · 64 ─────────────────────────── hot: 10 > 90% ─╮ ╭─ MEMORY ──────────────────────────────── /proc/meminfo ─╮
 │                                                         │ │ used 63.5 / 251.8 GiB  ·  25%           avail 188.3 GiB │
 │   █▁▁▂▅█▁▁ ▂▃▁▂▁▁▁▅ █▂▁▁▅▁▁▁ ▁▁▂▁▂▃▂█    00-31          │ │ ▕█████████████▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓░░░░░░░░░░░░░░░░░░░░░▏ │
 │   ▂▁▁█▅▂▃▁ █▅▄█▃▄██ ▁▁▁▂█▁▂▂ ▁▁▃▂▁▂▁▃    32-63          │ │ █ used 63.5  ▓ cache† 90.6  ░ free 97.7  swap† 0.0/8G   │
 │                                                         │ │                                                         │
 │   ramp ▁▂▃▄▅▆▇█  0 → 100%            cpu47 98  cpu43 98 │ │ MemTotal 263994772 kB · MemAvailable 197407768 kB       │
 ╰─────────────────────────────────────────────────────────╯ ╰─────────────────────────────────────────────────────────╯
 ╭─ TOP PROCESSES† · by avg cpu ─────────────────────── drill probe ─╮ ╭─ GPU† · 4× TITAN Xp ──────────────── values† ─╮
 │ PID      USER    CPU%  ▕share ▏  MEM%    RSS  COMMAND             │ │ #  UTIL              VRAM       TEMP  PWR     │
 │ 3381204  ml     612.4  ▕███▊  ▏   9.8  24.7G  python train.py     │ │ 0  ▕███████▏  ▏ 71%  10.9/12G   74°C  201W    │
 │ 3379011  ml     388.0  ▕██▍   ▏   4.1  10.3G  vllm serve          │ │ 1  ▕███▊      ▏ 38%   8.2/12G   61°C  118W    │
 │ 2210450  root    41.2  ▕▎     ▏   0.3   812M  jupyter-lab         │ │ 2  ▕██████▍   ▏ 64%   9.7/12G   70°C  176W    │
 │ 1902     user    12.5  ▕      ▏   0.1   150M  rex server          │ │ 3  ▕█▎        ▏ 12%   2.1/12G   44°C   62W    │
 │ 2871     root     1.1  ▕      ▏   0.0    64M  tailscaled          │ │                                               │
 │ 3389321  user     0.0  ▕      ▏   0.0     3M  bash (our probe)    │ │ nvidia-smi -lms 2000     coproc · 0 fork/tick │
 │ read-only · no kill · no signals           < > sort cpu  [ ] page │ │                                               │
 ╰───────────────────────────────────────────────────────────────────╯ ╰───────────────────────────────────────────────╯
 14:31:52 ▲ s2 WARN cpu 87% ≥ 75% for 8s                          local rex 1.0.1 rev 31 · fleet revs 19/37 (info only) 
 ←→ tab host  c cores  g gpu  P procs  < > sort  [ ] page  ↑↓ row  z window  o new shell  esc back  ? help              
```

**Alert + Offline — 120×35.** s2는 메모리 94%가 2틱 이상 유지되어 CRIT, s6은 호출이 3회 연속 응답하지 않아 OFF다(§7 OFF 정의). 배너는 CRIT/OFF가 있을 때만 헤더 아래 빈 줄 자리에 나타나므로 레이아웃이 밀리지 않는다. OFF 카드는 둥근 점선 테두리(`╭╌╮ ╎`)를 쓰고 전체를 `off`/dim으로 칠한다. 마지막 값을 진하게 남기면 살아 있는 것처럼 보이므로 큰 숫자는 지우고 `was` 줄과 끊김 표식 `╳`만 남긴다. 원인(무응답 횟수, 에피소드당 1회 돌린 `rex hosts check` 결과)과 백오프 카운트다운은 문장으로 쓴다. 카운트다운은 스피너 없는 정적 `↻ retry in 8s`이고, 10초 이상 남았으면 10초 단위, 10초 미만이면 1 Hz로 갱신한다.

```text
 ◆ rex·monitor  │  3 hosts  ● 1 ok  ▲ 0 warn  ■ 1 crit  ○ 1 off  │  fleet cpu 62%  mem 48%       ● live · 2s · 14:32:06 
 ■ CRIT  s2  mem 94% ≥ 90% for 40s  (118.3/125.8G)   │   ○ OFF  s6  no frame for 2m14s   │   a ack  ⏎ zoom s2           
 ╭─ ▸ s2 ──────────────────── ■ CRIT ─╮  ╭╌ s6 ╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌ ○ OFF ╌╮  ╭─ s15 ─────────────────────── ● OK ─╮ 
 │ CPU               MEM              │  ╎ last frame 2m14s ago               ╎  │ CPU               MEM              │ 
 │ █▀█ ▀▀█           █▀█ █ █          │  ╎                                    ╎  │ ▀▀█ ▀▀█           ▀▀█ █▀▀          │ 
 │ █▀█   █           ▀▀█ ▀▀█          │  ╎       ○  OFFLINE                   ╎  │  ▀█   █           █▀▀ ▀▀█          │ 
 │ ▀▀▀   ▀ %         ▀▀▀   ▀ %        │  ╎                                    ╎  │ ▀▀▀   ▀ %         ▀▀▀ ▀▀▀ %        │ 
 │ ⣿⣦⣶⣷⣾⣷⣶⣾⣿⣷⣄⣄⣠⣶⣄⣀⣠⣦⣾⣿⣿⣿⣷⣿⣿⣿⣿⣿⣿⣿⣿⣶⣶⣶ │  ╎   rex call: no reply ×3            ╎  │ ⠀⠀⠀⠀⢀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⢀⢀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀ │ 
 │ ⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿ │  ╎   rex hosts check: unreachable     ╎  │ ⣷⣶⣷⣾⣿⣿⣷⣦⣾⣿⣿⣶⣦⣤⣶⣷⣿⣿⣷⣴⣿⣶⣷⣤⣴⣶⣦⣶⣤⣦⣶⣦⣾⣶ │ 
 │ usr 79 sys 6 iow 2       2m ┄┄ now │  ╎                                    ╎  │ usr 31 sys 4 iow 2       2m ┄┄ now │ 
 │ MEM ▕██████████████▏▏ 118.3/125.8G │  ╎ ┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄ ╎  │ MEM ▕████            ▏ 63.5/251.8G │ 
 │ LOAD 14.60 13.90 12.20     0.46/c† │  ╎ was  cpu 54%  mem 33%  0.23/c†     ╎  │ LOAD 6.18 5.01 4.78        0.10/c† │ 
 │ GPU† 1× A100  96%    vram 71/80G   │  ╎ ▆▆▆▆▅▅▆▆▅▄▅▄▅▅▅▅▅▆▆▅ ╳             ╎  │ GPU† 4×  ▅▃▆▁  46%   vram 31/48G   │ 
 │ NET† ↓48.0M ↑2.1M  DISK† / 44%     │  ╎ ↻ retry in 8s          r retry now ╎  │ NET† ↓12.4M ↑3.1M  DISK† / 61%     │ 
 │ rex 0.1.0-p23 · rev 19 · 41 ms     │  ╎ rex 0.1.0-p23 · rev 19 · last 44ms ╎  │ rex 1.0.2-p2 · rev 37 · 38 ms      │ 
 ╰────────────────────────────────────╯  ╰╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╯  ╰────────────────────────────────────╯ 
                                                                                                                        
 ╭─ PULSE ──────────────────────────────────────────── last 2m · 60 samples ─╮ ╭─ EVENTS ───────────────────── a ack ─╮ 
 │ cpu                                                                       │ │ 14:32:01 ■ s2   mem 94% ≥ 90%  CRIT  │ 
 │ s2   ██▓▓█▓█▓█▓███████▓▓██▓█████▓▓▓▓▓▓▓▓▓▓▓▓█▓▓▒▓▒▓▒▓▒▒▓▒▒▒▒▒▓▒▒▓     87% │ │ 14:31:21 ▲ s2   mem 82% ≥ 80%  WARN  │ 
 │ s6   ▒░░░░░▒░░░░▒░░░░▒▒▒▒▒▓▒▓▓▓▒▓▒▒▒▒▒▒▒░░░░░░░░░▒▒▒▒▒░░░░╳······       — │ │ 14:30:00 ○ s6   no reply ×3  OFF     │ 
 │ s15  ░░░░░░░░░░░░▒░░░▒░░░▒░░░░░░░░░░░░░░░░░░░░░▒▒░░░░░░░░░░░░░░░░     37% │ │ 14:29:56 ◐ s6   no frame 4s  STALE   │ 
 │                                                                           │ │ 14:12:08 ● s15  online · rev 37      │ 
 │ mem                                                                       │ │ 14:12:08 ● s2   online · rev 19      │ 
 │ s2   ▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓▓██████████████     94% │ │                                      │ 
 │ s6   ░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░╳······       — │ │                                      │ 
 │ s15  ░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░     25% │ │                                      │ 
 │                                                                           │ │                                      │ 
 │ load/core†                                                                │ │ ┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄┄ │ 
 │ s2   ░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░    0.46 │ │ s6 backoff               2→4→8→…→60s │ 
 │ s6   ░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░╳······       — │ │ next retry            8s · attempt 4 │ 
 │ s15   ░       ░░░ ░░░░ ░░ ░░░░        ░    ░░░░░░░░░░░░░░░░   ░░░    0.10 │ │ r / R                 retry s6 / all │ 
 │      -2m                                                      now         │ │                                      │ 
 ╰───────────────────────────────────────────────────────────────────────────╯ ╰──────────────────────────────────────╯ 
 ←↑↓→ move  ⏎ zoom  a ack  r retry  R retry all  o new shell  s sort:alerts  p pause  ? help  q quit                    
```

**30대 Mini/Micro 목업**은 백로그(§13)로 옮겼다(이전 판 git 기록에 있다). 현재 함대는 3대다.

**그 밖의 상태.** CONNECTING: 제목 `⠋ CONNECTING`(실제 RPC가 진행 중일 때만 8 fps 스피너), 본문 `opening rex session · lease probe…`, warm start 값이 있으면 dim으로 표시. STALE: `◐ STALE 4s`, 값 dim, 오로라 정지, 경과 시간 1 Hz(60 s 이후 10 s 단위). PAUSED: 헤더 `‖ PAUSED since 14:32 · remote idle`(정적, 1 Hz 갱신 없음. pause 때 수집기가 세션을 destroy하므로 원격 부하 0). RESUMING: 블록을 새로 만들고 첫 프레임이 오면 OK glow 1회. 도움말(`?`): `Clear` + 가운데 둥근 Block(`min(84, w−4) × min(25, h−2)`), 폭 84 미만이면 1열로 접고 `↑↓`로 스크롤한다. 뒤 화면은 `faint`로 낮춘다.

**좁은 드릴다운(폭 < 110 또는 높이 < 32, 레이어의 기본 경우).** 헤더 1행 + 차트(행 수 `clamp(h − 12, 5, 9)`, 폭 전체, NOW 값은 차트 첫 줄에 접어 넣음: `37.2% usr 31.2 sys 4.9 iow 2.1 · ld 6.18`) + 그 아래 패널 영역 **하나**. `c`/`g`/`P`/`M`으로 CORES/GPU/PROCS/MEMORY 중 무엇을 채울지 고르고 탭 `[cores] gpu procs mem`으로 보여 준다. 80×24와 67×20 스냅샷을 §14에 둔다.

### 10.5 Full 카드 해부 (38×14)
| 행 | 내용 | 데이터 |
|---|---|---|
| 제목 | `▸`(선택) 이름 … 상태 글리프 + 단어 | 상태 머신 |
| 1–4 | `CPU`/`MEM` 라벨 + 3×3 세그먼트 숫자(OK는 `fg`, WARN/CRIT은 상태색). 3자리(100)면 `%`를 뺀다 | `C` 델타, `M` |
| 5–6 | 2행 오로라 braille(68샘플) | 링버퍼 |
| 7 | `usr/sys/iow` + `2m ┄┄ now` | `C` 필드 |
| 8 | `MEM ▕1/8 게이지▏ used/total G` | `M` |
| 9 | `LOAD 1 5 15` + `load1/ncpu` | `L`, `I`(캐시) |
| 10–11 | GPU(`1× A100` 등 이름은 `GI`), NET·DISK (없으면 빈 행을 아래로 모음). GPU 값은 `age_s > 2 × gpu_interval`이면 dim | `GI`, `G`, `NET`, `D` |
| 12 | `rex <버전> · rev <api> · <rtt>` | `meta`, `frame.rtt_ms`(`block.method format` 호출 1회 왕복) |

### 10.6 임계치와 히스테리시스 (이전 판의 `<70 / 70–85 / >85`를 대체)
| 메트릭 | WARN | CRIT | 비고 |
|---|---|---|---|
| CPU % (aggregate) | ≥ 75 | ≥ 90 | GPU/연산 서버는 CPU 70%대가 흔하다 |
| MEM % (`1 − MemAvailable/MemTotal`) | ≥ 80 | ≥ 90 | OOM 위험 때문에 CRIT 간격을 좁게 잡는다 |
| load/core (`load1 / ncpu`) | ≥ 1.0 | ≥ 1.5 | **raw load로는 판정하지 않는다**(이 서버들은 load 5–15가 정상이다). ncpu†가 없으면 load는 색 없는 텍스트로만 표시한다 |
| GPU util | — | — | 학습 서버에서 100%는 정상이라 알림하지 않는다. 온도 ≥ 85°C만 WARN†(설정 가능) |
| STALE | 연속 2틱(≈ 4 s) 프레임 없음 | — | |
| STALE 후 | 3틱이면 수집기가 probe 재생성(실패 1회로 셈) | — | §7.2 |
| OFF | 연속 3회 실패(호출 실패 또는 걸린 probe 재생성, §7 OFF 정의). 블록 소멸은 실패가 아님 | — | 이후 2 → 4 → 8 → … → 60 s 백오프 |

- **진입:** 임계치 이상이 연속 2틱. **해제:** 임계치보다 5pt(load/core는 0.1) 낮은 값이 연속 2틱. 경계에서 값이 흔들려도 glow가 반복되지 않는다.
- 카드 상태는 카드 안 메트릭 중 최악을 따른다. `config.toml`의 `[thresholds]`와 `[hosts.<label>.thresholds]`로 바꿀 수 있다.
- **색의 단일 기준:** 상태 판정과 ramp 색의 경계는 같은 숫자다. 메트릭별 임계치로 0–100을 정규화한 뒤 ramp에 넣는다(MEM은 `80→75, 90→90`, load/core는 `1.0→75, 1.5→90`으로 구간별 선형 사상). 그래서 "호박색 = WARN"이 모든 위젯에서 성립한다.

### 10.7 팔레트
원칙: (1) **배경은 칠하지 않는다**(`Color::Reset`). Rex/ghostty 사용자 테마와 투명도를 존중하고, 플로팅 레이어로 띄워도 "남의 앱"처럼 보이지 않는다. (2) 텍스트는 무채색 3단계(`fg` 값 · `dim` 라벨 · `faint` 장식). (3) **값을 표현하는 모든 그림은 하나의 value ramp로 칠한다.** (4) 상태색은 ramp 정지점에서 가져온다.

**Value ramp "Aurora" (다크).** 정지점 사이는 OKLab 선형 보간이다. 시작 시 `[Color; 101]` LUT로 한 번만 계산하므로 렌더 중 색 계산 비용은 0이다.

| 정지점 (정규화 값) | Truecolor | 256 | 16색 | mono 셰이드 |
|---|---|---|---|---|
| 0 (idle) | `#1D4E5C` | 23 | DarkCyan(Blue) | ` ` / `░` |
| 40 (정상) | `#2DBFA8` | 37 | Cyan | `░`→`▒` |
| 75 (WARN 시작) | `#F2B84B` | 215 | Yellow | `▓` |
| 90 (CRIT 시작) | `#FF7A59` | 209 | LightRed | `█` |
| 100 | `#FF4F86` | 204 | Red | `█` + BOLD |

**다크 테마 토큰** (기준 배경 `#0E1117`, 괄호는 대비비)

| 토큰 | Truecolor | 256 | 16색 | 용도 |
|---|---|---|---|---|
| `fg` | `#D7DCE8` (13.8) | 253 | White | 값, 큰 숫자(OK), 제목 |
| `dim` | `#8A93A8` (6.1) | 103 | Gray | 라벨, 축, STALE 값 |
| `faint` | `#3A4152` | 238 | DarkGray | 비선택 테두리, 트랙, `┄` 기준선 (장식 전용) |
| `accent` | `#A48CFF` (7.0) | 141 | Magenta | 선택 테두리, 브랜드 `◆`, 활성 패널 |
| `accent2` | `#5FD4E8` (10.9) | 80 | Cyan | 푸터·도움말의 키 |
| `ok` | `#2DBFA8` (ramp 40) | 37 | Green | `●` |
| `warn` | `#F2B84B` (ramp 75) | 215 | Yellow | `▲`, WARN 숫자·테두리 |
| `crit` | `#FF4F86` (ramp 100) | 204 | Red | `■`, CRIT 숫자·테두리 |
| `off` | `#6B7385` (4.0, 항상 단어 동반) | 243 | DarkGray | `○`, ghost 값, 점선 테두리 |
| `crit_bg` | `#3A1020` | 52 | (REVERSED) | 배너 배경 |
| `net_rx` / `net_tx` | `#5FD4E8` / `#F472B6` | 80 / 205 | Cyan / Magenta | 드릴다운 NET 표기(†) |

- 라이트 테마(백로그): `fg/dim/faint` = `#1D2230/#5E6678/#D3D8E2`, `accent/accent2` = `#6B4EE6/#0E7C93`, ramp = `#B9CDD2 #0F7C6E #A86400 #C2410C #C8104F`(흰 배경 대비 4.5:1 이상).
- **감지:** `--color never|16|256|truecolor|auto`. auto 순서는 `NO_COLOR` → mono, `COLORTERM ∈ {truecolor,24bit}` → truecolor(Rex 기본), `TERM`에 `256color` → 256, 그 외 16. `--theme auto`는 OSC 11로 배경을 묻고 **100 ms**만 기다린다(응답 없으면 `COLORFGBG`, 그다음 dark. 라이트 테마가 생기기 전까지 밝은 배경에서도 dark 토큰을 쓴다). `t`로 dark → mono를 순환한다(light와 설정 저장은 백로그).
- **mono/NO_COLOR:** 값 `BOLD`, 장식 `DIM`, WARN `BOLD`, CRIT `BOLD|REVERSED`, 선택은 `▸` + Thick 테두리, ramp는 `░▒▓█` 셰이드. 상태 단어가 항상 함께 있어 정보가 사라지지 않는다.
- **색약:** ramp는 명도와 색상이 함께 변한다(teal → amber → rose). `--palette cvd`(viridis 계열)는 백로그다.

### 10.8 글리프
- 테두리 `╭─╮│╰╯`(Rounded), OFF는 `╭╌╮ ╎ ╰╌╯`. 큰 숫자 3×3 `▀▄█`. 2행 이상 시계열은 braille, 1행은 `▁…█`. 게이지는 1/8 블록 `▏▎▍▌▋▊▉█` + 캡 `▕ ▏`. 상태 `● OK ▲ WARN ■ CRIT ◐ STALE ○ OFF ‖ PAUSED`, 스피너 `⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏`, 재시도 대기 `↻`(ASCII `~`), 끊김 `╳`(ASCII `x`), 선택 `▸`.
- **Ambiguous 폭 대책:** `● ▲ ■ ◐ ○ ▸ ┄ ╭`와 박스·블록 문자 상당수는 East Asian Ambiguous라, 한국어 환경에서 "모호 문자 = 전각"이면 2칸이 된다. `↻ ╳`도 같은 대상이다. 시작 시 CPR(`\e[6n`)로 `●`의 폭을 한 번 재서 2칸이면 ASCII 세트로 자동 전환한다. `--glyph-test`로 눈으로 확인할 수 있다. 모든 UI 문자열은 `Glyphs` 테이블을 거쳐 출력하고(`·`→`-`, `≥`→`>=`, `→`→`->` 등도 함께 치환), 레이아웃은 `unicode-width`로 잰 실제 폭으로 자른다. 화면 라벨은 영어로 고정한다. Nerd Font 글리프와 이모지는 쓰지 않는다.

### 10.9 모션 규칙
- **변화가 없으면 프레임도 없다.** 다시 그리는 경우는 (a) 데이터 틱, (b) 입력·리사이즈, (c) 진행 중인 트윈, (d) STALE의 1 Hz 경과 시간과 OFF 재시도 카운트다운(10초 이상이면 10초 단위), 이 넷뿐이다. PAUSED는 정적이다. ctl heartbeat는 별도 타이머로 깨어나지 않는다(§4.4).
- **전역 상한 15 fps**(`FRAME_MIN = 66 ms`). 수집기의 호스트 호출은 순차라 한 틱의 프레임이 수백 ms에 걸쳐 도착한다. 그래서 TUI는 `frame`을 모델에만 반영하고 draw·트윈·하트비트는 수집기의 `tick` 이벤트에서 1회 시작한다(§4.4). `tick`이 `2 × interval` 동안 오지 않을 때만 첫 프레임부터 50 ms 창으로 묶는 폴백을 쓴다. 입력은 기다리지 않는다. 출력은 DEC 2026 synchronized update로 감싼다.
- 모든 애니메이션은 유한하다. 루프 pulse, 상시 스피너, 초 단위 시계는 금지한다(스피너는 실제 연결 RPC가 진행 중일 때만 돈다). `FocusLost`(draw 자체도 멈춤), `p`, `--motion off`, `REX_MONITOR_MOTION=off`이면 트윈이 즉시 최종값으로 간다.

| 모션 | 트리거 | 길이 / 프레임 | 범위 |
|---|---|---|---|
| 숫자 롤 + 게이지 슬라이드 | 새 샘플, \|Δ\| ≥ 2pt | 240 ms ease-out cubic, ≤ 4프레임(같은 트윈 공유) | 해당 카드 |
| 그래프·PULSE 진행 | 새 샘플 | 없음(새 열 append) | — |
| live 하트비트 | `tick` 수신 | 헤더 `●` 2프레임 밝아짐(트윈 프레임에 합승) | 1셀 |
| 상태 glow | 상태 전이 | 600 ms 지수 감쇠, ≤ 9프레임, **1회** | 카드 테두리 |
| 배너 등장 | CRIT/OFF 발생 | 2프레임 슬라이드 후 정적. **깜빡임 없음** | 배너 1행 |
| 배너 해소 | 모든 CRIT/OFF 해제 | 600 ms fade(`crit` → `dim` → 사라짐) | 배너 1행 |
| Zoom in/out | `⏎` / `esc` | 200 ms, 3프레임, 외곽선 Rect만 보간 | 전체 |
| 스피너 | 실제 연결 시도(`session.create`/`new_block` RPC)가 진행 중인 동안만. 백오프 대기 중에는 정적 `↻ retry in 8s` | 8 fps | 1셀 |
| 경과 시간 / 카운트다운 | STALE, OFF 존재 시 | 1 Hz(60 s 이후 10 s 단위). OFF 카운트다운은 10 s 이상 남으면 10 s 단위 | 해당 줄 |

`--motion reduced`: 롤·슬라이드·zoom을 끄고 glow는 정적 상태색이다. `--motion off`: 틱당 정확히 1프레임.

| 상황 (3대, 2 s 틱, 120×35) | 2초당 프레임 | 평균 fps |
|---|---|---|
| motion off | 1 | 0.5 |
| 기본, 변화 작음(\|Δ\| < 2pt) | 1–2 | ≤ 1 |
| 기본, 값 변화 | 1 + 4 | 2.5 |
| 상태 전이 발생한 틱 | + 9 | ≤ 7 |
| 절대 상한 | 30 | 15 |

### 10.10 키맵
| 키 | Overview | Zoom |
|---|---|---|
| `?` | 도움말 | 도움말 |
| `q` / `Ctrl-C` | 종료(수집기가 자기 세션을 destroy. 실패해도 원격 probe는 lease 안에 스스로 끝남) | overview로 복귀(`q`) |
| `esc` | 오버레이 닫기 → 필터 해제. 그 외엔 `--layer` 모드(`resource_monitor_open`이 켬)면 레이어를 닫고, 탭·단독 모드면 아무 동작 없음(실수 종료 방지) | overview로 복귀 |
| `←↑↓→` / `hjkl`, `1`–`9` | 그리드 이동, n번째 호스트로 점프 | `←→` 이전/다음 호스트, `↑↓` 행 이동 |
| `⏎` / `Space` | zoom | |
| `Tab` / `Shift-Tab` | | 다음/이전 호스트 |
| `s` / `S` | 정렬 alerts → name → cpu → mem → ld (역순) | |
| `v` | 밀도 순환(Full → Compact → List) | |
| `c` `g` `P`, `<` `>`, `[` `]`, `z` | | 패널 포커스(cores/gpu/procs), 정렬, 페이지, 창 2m/5m/15m |
| `/` | 필터(이름/그룹) | 프로세스 이름 필터 |
| `p` | 일시정지/재개(원격 idle) | 같음 |
| `a`, `r` / `R` | 알림 ack, 선택/전체 즉시 재시도 | 같음 |
| `t`, `m` | 테마 순환(dark → mono), 모션 on → reduced → off | 같음 |
| `o` | 선택 호스트에 **새** Rex 셸 세션(라벨 `<host>-shell`) 열기. 기존 세션에는 절대 attach하지 않는다. 레이어 모드면 창이 열린 뒤 레이어를 닫는다(§4.5 규칙 6–8) | 같음 |

마우스는 기본 off다(켜면 Rex의 텍스트 선택을 빼앗는다). `--mouse`로 켠다. 푸터는 유효한 키만 보여 주고, 좁으면 오른쪽부터 줄인다.

### 10.11 접근성과 기계 판독
- 상태 = 글리프 + 단어 + 색. 색을 모두 빼도 의미가 남는다. 숫자는 항상 텍스트로도 있다. 깜빡임 SGR은 쓰지 않는다.
- `--gc`: GC만(§4.5 규칙 2, 두 번 스캔) 돌리고 끝낸다. 크래시 뒤 rex-monitor를 다시 쓰지 않는 사용자를 위한 정리 수단이다.
- `--plain`(틱마다 `s2 WARN cpu 87% mem 78% ld/c 0.46` 1줄), `--snapshot-json`(구조화 1회 출력), `--dump`(수집기 이벤트 JSON 그대로, 디버깅용).

### 10.12 ratatui 매핑
| 요소 | 구현 |
|---|---|
| 카드 | custom `HostCard: Widget`(`render_full/compact/list`, mini/micro는 백로그). `Block::bordered().border_type(Rounded)` + 오른쪽 정렬 상태 제목. 내부는 고정 오프셋 `buf.set_stringn`(할당 0) |
| 큰 숫자 | `BigDigits`(`[[&str; 3]; 10]` 테이블) |
| 오로라 | custom `AuroraBraille { data, rows, lut, guides }`. ratatui `Chart`/`Canvas`는 데이터셋당 한 색이라 쓰지 않는다 |
| 1행 스파크, 게이지, 히트 | custom `Spark`, `EighthGauge`, `HeatStrip`, `CoreGrid`(셀마다 ramp 색) |
| 드릴다운 표 | `Table` + `TableState` |
| 테마 | `ui/theme.rs`: 토큰 → (truecolor, 256, 16, mono), `lut: [Color; 101]`. 시작 시 한 번 확정하고 렌더 경로에서는 분기하지 않는다 |
| 애니메이션 | `ui/anim.rs`: 고정 배열 `Tween { from, to, start, dur }`, `next_deadline()`, `step()` |

---

## 11. 디렉터리 구조

```text
rex-monitor/
├── Cargo.toml / Cargo.lock
├── README.md                     # 설치, init.lua 연동, 키맵, 트러블슈팅(세션 위생 규칙 포함)
├── PLAN.md                       # 본 문서
├── config.example.toml           # thresholds, hosts.<label>.{group,ignore,thresholds}, interval, gpu_interval
├── lua/
│   ├── collector.lua             # 장수명 수집기 (rex do). include_str!로 바이너리에 내장
│   └── resource_monitor.lua      # Rex 플러그인: open(new_layer, --layer) / tab / pick(rex.ui.pick) / open_shell
├── probe/
│   ├── linux.sh                  # bash ≥ 4 lease probe (+ nvidia-smi coproc). include_str!
│   ├── macos.sh                  # bash 3.2 호환 lease probe (백로그)
│   └── push.sh                   # bash 없는 호스트용 수명 제한 push 루프 (백로그)
├── src/
│   ├── main.rs                   # clap 인자, 모드 분기(TUI / --layer / --dump / --gc / --plain / --snapshot-json / --bench-render / --glyph-test)
│   ├── discovery.rs              # `rex hosts list --json`, `rex hosts check`
│   ├── collector.rs              # 자산 설치(내용 해시 경로), `rex do` spawn·감시·재시작, ctl 파일(nonce, heartbeat, 정리), Event 디코드
│   ├── frame.rs                  # 프레임 와이어 포맷 파서 (N/C/I/K/M/L/U/NET/D/GI/G/G!/P/END, 고정 태그·제어 문자 치환)
│   ├── model.rs                  # Host, 링크·건강 상태, 키별 델타(U 시간 기준), 링버퍼(450), 히스테리시스
│   ├── history.rs                # warm start: history.bin 원자적 쓰기·읽기
│   ├── config.rs                 # config.toml + CLI 병합 (Phase 3)
│   ├── snapshot.rs               # 사용자 캐시 snapshot.json 원자적 쓰기 (피커용: 상태 변화 시 즉시, 값 변화는 최대 15초마다, 종료 시)
│   ├── ui.rs                     # 이벤트 루프(§10.9), 패닉 훅·시그널 복구, 입력 처리
│   └── ui/
│       ├── view.rs               # overview(티어별), drilldown, banner, pulse/events, help
│       ├── widgets.rs            # HostCard, BigDigits, AuroraBraille, EighthGauge, HeatStrip, CoreGrid
│       ├── theme.rs              # 토큰·ramp LUT·색 깊이/테마 감지
│       ├── glyph.rs              # Glyphs 테이블(Unicode/ASCII), 폭 측정
│       └── anim.rs               # 트윈, deadline
└── tests/
    ├── fixtures/                 # 실측 프레임: s15(4 GPU, 코어 최다 드릴다운), s2(1 GPU), s6(GPU 구성은 Phase 1 첫 프레임으로), 잘린 프레임, 악성 args
    ├── frame_tests.rs            # 파서·델타·클램프
    ├── collector_stream_tests.rs # 가짜 수집기 JSON 스트림 → 상태 전이
    ├── ui_snapshot_tests.rs      # TestBackend 스냅샷
    └── fake_collector.lua        # (선택) rex 없이 돌릴 수 있는 스크립트형 가짜 스트림 생성기
```

---

## 12. Cargo 의존성 (최소)

| 크레이트 | 기능 | 이유 |
|---|---|---|
| `ratatui` 0.30 | (기본 crossterm 백엔드) | 렌더링. `crossterm`은 ratatui 재수출을 쓴다 |
| `tokio` 1.x | `rt`, `macros`, `process`, `io-util`, `time`, `sync`, `signal`, `fs` | 자식 프로세스 stdout 비동기 읽기, 타이머, 시그널. 단일 스레드 런타임(`rt`)으로 충분하다 |
| `serde`, `serde_json` | `derive` | 수집기 이벤트, `hosts list --json`, 스냅샷 |
| `clap` 4 | `derive` | CLI |
| `anyhow` | | 에러 |
| `dirs` | | 사용자 캐시 디렉터리 |
| **추가 예정** `toml` | | `config.toml` (Phase 3) |
| **추가 예정** `unicode-width` | | 폭 계산(ratatui 전이 의존성이지만 직접 사용하므로 명시) |

제외: `rand`(백오프 jitter는 PID·시각 기반 간단한 해시로 충분), `thiserror`, `tracing`/`tracing-subscriber`(로그는 `--log <file>`에 `eprintln!` 수준 파일 쓰기로 충분, 필요해지면 재검토), `chrono`. 릴리스 프로필은 `lto = "thin"`, `codegen-units = 1`, `strip`, `panic = "abort"`다. `abort`에서는 Drop guard가 돌지 않으므로 터미널 복구는 Drop이 아니라 **패닉 훅**이 맡는다. 대체 화면에 들어가기 전에 훅을 설치하고, 훅은 synchronized update 종료(`\e[?2026l`), focus/mouse 보고 끄기, raw mode 해제, 대체 화면 나가기를 한다. SIGHUP/SIGTERM도 같은 경로로 처리한다(ctl에 quit을 쓰고 복구).

---

## 13. 마일스톤

### Phase 0 — 전송 PoC (완료, 2026-12-10)
- [x] `rex hosts list --json` 구조 확인, 엔드포인트가 Rex 서버(sshd 아님)임을 확인
- [x] rev 31 클라이언트에서 rev 19 원격으로 `session.create/attach/new_block/destroy`, `block.event`(`"\n"`), `block.method format {format:"text"}`, `session.describe_block` 동작 확인
- [x] 숨김 블록(`shell:"none"`, 어떤 창에도 표시 안 됨) 확인
- [x] `\e[H\e[2J\e[3J`로 스크롤백이 자라지 않음 확인(`format`이 6줄만 반환)
- [x] push-loop PoC `rex do collector.lua`: 3대, 2 s, 6초 실행, RSS 약 46 MB, CPU 0.02 s
- [x] lease probe(s15): pull 3회 성공, poke 없이 8초 뒤 probe 자체 종료, `describe_block` → `null`
- [x] dash에 `read -t` 없음 → bash 필수 확인
- [x] nvidia-smi spawn 비용 측정(s2, s15), `-lms` coproc 방식과 `trap EXIT` 정리 검증(s15)
- [x] s15 rev 37 업그레이드 후 lease PoC 재검증
- [x] Rex Lua 타이머(`rex.every`), `rex.server().call`, `rex.ui.pick` 존재 확인. 로컬에서 `io.read`/`io.open`, `--timeout`(기본 10s) 확인

### Phase 1 — 수집 경로 완성 (`--dump`로 검증)
**관문(구현보다 먼저):**
- [ ] 장수명 연결(부분 확인: 2026-12-10 맥북에서 `--for`·`--timeout` 없이 `rex do` 한 연결이 3대 수집을 68초 유지, `--timeout` 의미와 T 값은 미정): `rex.server(h)` 연결이 60초 이상(기본 `--timeout` 10 s 초과) 유지되는지. `--timeout`이 연결 수명을 자르는지 접속·요청 시간만 자르는지 확인하고 T 값을 정한다(§4.1). `--for` 생략 시 동작도 확인(§4.4)
- [ ] 도달 불가 호스트에 대한 `call` 블로킹 시간과, 그동안 다른 호스트의 lease가 유지되는지. `rex.every` 콜백·코루틴이 동시에 도는지

**미검증 API·동작 확인(rev 19와 37 모두):**
- [x] `session.list`, `session.list_blocks`, `server.version`의 응답 필드 이름(api revision, 플랫폼). rev 37만 확인(3대 모두 rev 37로 업그레이드되어 rev 19 대상 없음), §2.3
- [ ] 한 연결에서 여러 세션에 attach할 때 기존 attach 유지 여부, 다른 인스턴스 연결에 대한 영향(§4.5 규칙 3)
- [x] `format`의 `unwrap`/`trim` 인자(거부 시 폴백, §4.6), 6줄보다 긴 드릴다운 프레임(s15). rev 37에서 인자 수용, 드릴다운 프레임 66–74줄(약 3.2–3.8 KB)이 `END`까지 온전히 옴(s15·s2·s6)
- [x] paste 요청 본문 무결성(rev 37 3대 확인): probe가 `N <n> <req>`로 되돌려 주는 값으로 `d L6 T2` 등이 그대로 오는지(bracketed paste·echo 없음)
- [ ] self-clocked 루프(§4.2): interval 프레임, keepalive 없는 lease 만료, EOF 처리. 실패하면 검증된 pull 루프로 폴백
- [ ] `session.destroy` 시 probe·nvidia-smi 종료(trap `HUP`), E2E "pause 직후 nvidia-smi 잔존 0"
- [ ] bash 부재 감지(첫 프레임 전 블록 소멸 2회)의 실제 모습
- [ ] 원격 bash 버전 기록(`I` 줄), s2의 nvidia-smi coproc(s15에서만 검증), `read -t 0.05` 드레인
- [ ] `rex do` CLI를 `kill -9`했을 때 Lua 스크립트도 끝나는지: probe의 N이 더 오르지 않고 lease 안에 블록이 사라지는지. 스크립트가 CLI보다 오래 살면 EPIPE·heartbeat 종료로 막는다
- [ ] stdout이 파이프일 때 `print`가 줄 단위로 나가는지(필요하면 flush)
- [ ] 원격 Rex 재시작 후 복원된 `rex-monitor` 세션의 블록 상태(s15에서만, **사용자 승인 시**)
- [ ] 로컬 플러그인 API(§2.3, §3.3): `session.new_layer`/`new_window`, 포커스가 원격 세션일 때 레이어 블록이 어느 서버에서 도는지, 키바인딩 문법, `rex config check/reload`, `open_shell`로 원격에 새 세션+창 열기

**구현:**
- [x] (코드 완료, 실측 전) `lua/collector.lua`: 세션/블록 수명주기, self-clocked 읽기 + keepalive, `(block_id, N)` 중복 제거, 빠른 시작, 호출 데드라인·느린 레인, §7.2 오류 매핑(409 1회 재attach, 걸린 probe 재생성), GC(§4.5 규칙 2–3), 백오프, pause 시 poke 중단 + destroy, ctl(nonce, heartbeat, EPIPE) 종료, `tick` 이벤트
- [x] (코드 완료, 실측 전) `probe/linux.sh`: §4.2 골격(`trap … EXIT` + `trap exit HUP TERM INT`, `exec 2>/dev/null`, 요청 줄 파싱, eval coproc), fork 금지 구문 준수, `timeout` 감싼 `df -lkP`·`ps`, 인터페이스별 NET, `GI`/`G` age, 문자열 치환, 80칸 미만 줄
- [x] (코드 완료, 실측 전) `src/collector.rs`: 내용 해시 자산 설치, spawn, ctl 쓰기·정리, 수집기 재시작 백오프
- [x] `src/discovery.rs`: `rex hosts list --json`
- [x] `src/frame.rs`: 와이어 포맷 파서(고정 태그, N/END 일치). 픽스처는 로컬 bash로 돌린 실제 probe 출력 + 손으로 만든 s2 프레임이다. s15·s2·s6 실측 프레임 픽스처는 아직 없다

**클라우드 구현 메모 (2026-12-10, rex 없이 검증):**
- `cargo test`에 가짜 Rex 서버 위에서 `collector.lua`를 돌리는 시나리오 8개가 들어 있다(`tests/collector_harness.lua`, lua5.1 필요): 프레임·틱, 죽은 호스트 격리, pause 시 세션 0개, heartbeat 정지 시 종료와 정리, nonce 불일치, GC 두 번 스캔 규칙(사용자 세션·외부 블록 세션·살아 있는 probe 세션 보존), 걸린 probe 재생성, 드릴다운 `d`/`n` 요청.
- `tests/fake-bin/rex`로 `PATH`를 바꾸면 `rex-monitor --dump`를 실제 FIFO·ctl·heartbeat 경로로 끝까지 돌릴 수 있다. TUI `kill -9` 후 수집기가 EPIPE로 1초 안에 종료, 수집기 `kill -9` 후 TUI가 재시작하는 것까지 확인했다.
- 실측에서 확인할 가정: `rex.sleep`의 소수 초 지원(빠른 시작 0.3 s/1.0 s), `session.list`·`list_blocks`·`server.version` 필드 이름(코드는 `sessions`/`blocks`/`session_id`/`block_id`/`label`/`api_revision`/`rex_version`과 몇 가지 대안을 받는다), `rtt_ms`는 Rex Lua에서 벽시계 ms를 얻는 방법을 확인할 때까지 비워 둔다.
- 줄 길이 제한 때문에 `K`는 코어당 `idx total idle_all` 세 값으로 줄였고(한 줄에 3코어), `P`의 args는 30자로 자른다. `D`의 마운트 경로 공백은 `\040`으로 쓴다. `GI`의 이름 공백은 `_`로 쓴다.

**측정 → §8.2 갱신:** 원격 probe CPU·fork 수/프레임, 원격 RSS, 프레임 크기와 네트워크량, lease 수집기 RSS/CPU(3대, 틱당 RPC 최대 2개 + ctl 읽기), p99 틱 시간(→ lease 식).

- 수용 기준: `rex-monitor --dump --count 30`이 3대에서 모두 `frame` 이벤트를 내고, 종료 후 lease 시간 이내에 원격 3대 모두 `rex-monitor` 세션 0개, 사용자 세션 목록 불변. 한 호스트를 막아도(사용자 통제 하) 나머지 호스트는 OK 유지

### Phase 2 — 완성돼 보이는 MVP
- [ ] 델타(U 시간 기준, 키별 기준선), 링버퍼 450, 링크/건강 상태, 히스테리시스, 임계치 정규화
- [ ] 이벤트 루프(§10.9: `tick` 단위 draw, 15 fps 상한, 변화 없으면 0프레임, FocusLost 시 draw 정지), 패닉 훅·최소 크기
- [ ] 다크 truecolor + 256 테마와 ramp LUT
- [ ] BigDigits, AuroraBraille, EighthGauge, 블록 Spark, HeatStrip(PULSE + EVENTS)
- [ ] Full / Compact / List(남는 높이 사용) 티어, 2+1 금지 `pick_tier`, 헤더·푸터·배너, 정렬(등급 안정)·선택·pause
- [ ] warm start 히스토리(`history.bin`), `snapshot.json`(피커용)
- [ ] `lua/resource_monitor.lua`의 `open`(로컬 레이어, `--layer`, `esc`로 닫기)만
- 수용 기준: 핫키로 레이어가 열리고, 120×35 / 80×24 / 67×20 스냅샷이 큰 숫자·오로라까지 §10.4와 같다. 마지막 실행 후 15분 안에 레이어를 열면 첫 draw에 오로라/PULSE가 비어 있지 않다. 열고 나서 첫 라이브 CPU 값이 2초 안에 나온다(rev 19, rev 37). idle 60초 draw ≤ 31(motion off)

### Phase 3 — 드릴다운과 다듬기
- [ ] Zoom 드릴다운(9행 차트 + 기준선, CORES, MEMORY 스택, TOP PROCESSES, GPU), 좁은 드릴다운(탭 1패널), `d`/`n` 요청 연동
- [ ] 모션(롤, glow, 배너, zoom), `m`/`--motion`, mono 테마와 `t`, ASCII 글리프 세트, OSC 11 테마 감지, CPR 폭 측정, `--glyph-test`
- [ ] collector 자기 비용 표시(§10.1-7), `config.toml`, `--plain`/`--snapshot-json`/`--gc`
- [ ] 피커 `resource_monitor_pick`(캐시 회색 표시 + `◆ open monitor`), `open_shell`과 `o`
- 수용 기준: §8.2 목표 전부(TUI < 15 MB, < 0.5% CPU, 3대 120×35 렌더 p99 < 2 ms)

### Phase 4 — Rex 통합과 배포
- [ ] `resource_monitor_tab`, 수집기 싱글턴 + 60초 linger(§4.4)
- [ ] `rex config check && rex config reload` 검증, 플로팅 레이어 E2E(§14.4)
- [ ] README(설치 `cargo install --path .`, init.lua 예시, 세션 위생 규칙, 업그레이드 주의)
- [ ] (선택, 범위 밖) SSH 폴백 `Transport`, `data.connect` 직접 연결 검토

### Backlog (실수요가 생길 때)
- Mini / Micro 티어와 히트 메트릭 `H`, 30대 목업과 30대 스냅샷 테스트
- `probe/macos.sh`(§6.3), `probe/push.sh`(bash 없는 호스트, §6.5)
- 라이트 테마, `--palette cvd`, 테마 선택 저장
- 순간 CPU 기반 프로세스 정렬(`/proc/<pid>/stat` 델타)

---

## 14. 테스트 계획

1. **단위 테스트 (`cargo test`, 네트워크 없음)**
   - `frame.rs`: `tests/fixtures/`의 실측 프레임(s15 4 GPU, s2 1 GPU, s6, s15 드릴다운 프레임, `END` 없는 잘린 프레임, N/END 불일치, `I` 없는 프레임, 모르는 태그, GPU 값 `[N/A]`, `G! dead`, ESC·CR·가짜 `END 99`가 든 args)을 파싱한다.
   - 델타: CPU/NET 카운터 증가, 리셋(음수 → 샘플 버림), 새 인터페이스(기준선만), 비현실적 점프 버림, `U` 감소(재부팅), ncpu 변화. 중복 제거 키 `(block_id, N)`와 새 블록에서 N이 0부터 다시 시작하는 경우.
   - 히스테리시스: 74/76/74/76 진동에서 전이 없음. 2틱 진입, 5pt 해제.
   - `pick_tier`: §10.3 검산(3대 @100×40, @90×45 포함, 2+1이 나오지 않음) + 경계값. 링버퍼 순환. warm start 읽기·쓰기(15분 경계).
   - discovery: `rex hosts list --json` 픽스처 파싱(빈 목록, held 호스트).
   - 크기 속성 테스트: 1×1부터 300×120까지 무작위 크기와 무작위 리사이즈 순서로 `TestBackend`에 그려도 패닉이 없다.
2. **가짜 수집기 스트림 테스트**
   - `Collector`의 입력을 추상화해(`impl AsyncBufRead`) 스크립트된 JSON lines(`hello` → `state connecting` → `meta` → `frame` × N + `tick` → `state offline` → `frame` …)를 넣고 건강 상태 전이(CONNECTING → OK → STALE → OFF → OK), 이벤트 로그, `Exited` 후 재시작 백오프를 검증한다.
   - 같은 스트림으로 `TestBackend` 스냅샷(120×35, 80×24, 67×20, 드릴다운 120×35·80×24·67×20, alert/offline, help 80×24·67×20, NO_COLOR, ASCII)을 만들고 줄 폭과 줄 수를 정확히 비교한다.
   - 모션 예산: 가짜 시계로 idle 60초 draw ≤ 31(motion off), 평균 ≤ 3 fps, 15 fps 상한을 넘지 않음, OFF 호스트가 있어도 백오프 대기 중 스피너 draw 없음, PAUSED 중 1 Hz draw 없음.
3. **E2E (s15 / s2 / s6, 수동 또는 `scripts/e2e.sh`)**
   - 시작 전 각 호스트에 라벨 `rex-monitor-tmp` 세션(Phase 0 잔재)이 남았는지 확인한다. 있으면 사용자에게 알리고 **승인을 받은 뒤에만** 지운다.
   - 시작 전 각 호스트의 `session.list`를 저장한다(사용자 세션 id 집합).
   - `rex-monitor --dump --count 30` 정상 종료 → lease 시간만큼 대기 → 각 호스트에 라벨 `rex-monitor` 세션 **0개**, 사용자 세션 집합이 그대로인지 확인한다.
   - TUI `kill -9` → 수집기가 heartbeat로 종료 → 원격 블록 lease 만료 → 다음 실행의 GC(두 번 스캔)가 빈 세션을 지움 → 최종 0개.
   - 수집기(`rex do`) `kill -9` → probe의 N이 더 오르지 않고 lease 안에 블록 소멸 → TUI가 재시작 → 이전 세션 GC → 0개 잔존.
   - `p` 일시정지 직후와 10초 뒤 → 원격에 probe/nvidia-smi 프로세스 0개(`rex-monitor` 세션 없음).
   - GPU 호스트(s15, s2): 종료 후 잔존 `nvidia-smi` 0개.
   - 혼합 rev: s15(rev 37)와 s2/s6(rev 19)에서 같은 결과.
   - 두 인스턴스를 같은 순간에 시작하고 interval 변경 요청을 섞는다: 서로의 live 세션을 GC하지 않고, 세션 수와 프레임 연속성이 유지된다.
   - 한 호스트의 엔드포인트를 막는다(사용자 통제 하에 Tailscale ACL 또는 그 호스트의 `rex.service` 정지, **사용자 승인 시**): 나머지 호스트가 OK를 유지한다.
   - 이 테스트는 `rex-monitor` 라벨 세션 외에는 어떤 세션도 만들거나 바꾸지 않는다.
4. **Rex 통합:** `rex config check` 통과, `ctrl+b>m` 레이어 열기/닫기(닫으면 TUI 종료 → 위 정리 규칙), `esc`로 레이어 닫기, `ctrl+b>M` 피커가 캐시를 읽고 `<host>-shell` 새 세션으로 점프. 원격 사용자 세션에 포커스를 둔 채 `ctrl+b>m`을 눌러도 그 원격 호스트의 `session.list`와 그 세션의 블록 목록이 바뀌지 않는다.

---

## 15. 열린 질문 / 위험

| # | 항목 | 영향 | 대응 |
|---|---|---|---|
| 1 | **동시 인스턴스.** 레이어와 탭을 동시에 열면 수집기 2개가 같은 호스트에 각자 세션을 만든다 | 원격 probe 2배, GC 경합 | GC는 두 번 연속 스캔 + 자기 세션 제외 + make-before-break(§4.5 규칙 2)로 남의 live 세션을 지우지 않는다. Phase 4에서 수집기 싱글턴(§4.4)으로 probe 중복을 없앤다 |
| 2 | 수집기의 순차 RPC. 응답 없는 호스트 하나가 틱 전체를 막을 수 있다(3대에서도) | 함대 전체 STALE·블록 재생성, ctl(quit/pause) 무반응 | 호출 데드라인, 실패 호스트만 `fails++`, 느린 레인, 재연결은 틱당 1개, `lease = max(6, 3 × interval, 2 × p99_tick)`(§4.1). `--timeout`의 의미와 병렬 콜백은 Phase 1 관문 |
| 3 | `rex do` 수집기 46 MB(push-loop PoC 측정)는 Rex 런타임 자체 비용이라 줄일 여지가 적다 | 가벼움 목표 | 수용. 더 줄여야 하면 `data.connect` 직접 연결(§3.2 D)을 재검토 |
| 4 | Rex API가 rev 37 이후 바뀔 가능성(`block.method format` 인자 등) | 수집 중단 | CONNECTING마다 `server.version`을 다시 읽어 rev 변화 감지, 인자 capability 폴백, rev 19/37 E2E를 CI 체크리스트로 유지 |
| 5 | `format`이 프레임을 반쯤 그린 화면을 읽을 가능성 | 잘린 프레임 | 단일 `printf` 출력 + 첫 줄 `N`과 끝 줄 `END` 일치 검증으로 버림. 빈도는 Phase 1에서 측정 |
| 6 | paste 이벤트가 bracketed paste로 감싸지거나 echo될 가능성(버전별) | probe가 요청을 잘못 읽음 | `stty -echo`, 요청 문자열에서 `\e[200~` 제거. `\n` keepalive는 rev 19/37에서 확인됨. 요청 본문(`d`, `L…`)의 무결성은 미검증이다. Phase 1에서 probe가 `N <n> <req>`로 되돌려 주는 값으로 확인한다 |
| 7 | 원격 업그레이드(s2/s6) 시 사용자 프로그램 종료 | 사용자 작업 손실 | 계획은 업그레이드에 의존하지 않음. 시기는 사용자가 결정(§9.2) |
| 8 | nvidia-smi Persistence Mode Disabled → coproc 시작 시 NVML 초기화가 느림 | 첫 GPU 값 지연 | 첫 프레임은 GPU 없이 내보내고 이후 채움. coproc이므로 lease당 1회만 비용(`GI` 조회 1회 포함). interval 변경·FocusLost로 블록을 다시 만들지 않으므로 추가 초기화 없음 |
| 9 | Ambiguous 폭 터미널 설정 | 레이아웃 깨짐 | CPR 측정 후 ASCII 자동 전환, `--glyph-test` |
| 10 | 프로세스 표의 `args`에 사용자 정보가 노출됨(드릴다운) | 화면 공유 시 노출 | 드릴다운에서만 요청. `--no-procs` 옵션 |
| 11 | `rex hosts check`의 출력 형식이 버전마다 다를 수 있음 | OFF 원인 문장 누락 | 실패하면 원인 없이 OFF만 표시 |
| 12 | 원격 Rex 서버의 블록 생성·소멸 비용(재연결이 잦은 경우) | 원격 서버 부하 | 백오프 하한 2 s, 상한 60 s. interval·lease 변경은 요청 줄로 처리해 재생성 없음. Phase 1에서 재연결 폭주 테스트 |
| 13 | `--timeout`이 연결 수명을 자른다면 장수명 수집기 구조 자체가 흔들림 | 아키텍처 | Phase 1 첫 관문. 수명을 자른다면 큰 T를 쓰고 호출 데드라인은 느린 레인·호스트별 콜백으로 대신한다 |
| 14 | 원격 재시작 후 복원된 `rex-monitor` 세션이 죽은 블록을 들고 돌아옴 | 세션 누수 | GC 규칙 2의 "모든 블록이 probe이고 `2 × lease` 동안 프레임 변화 없음" 조건. Phase 1에서 s15로 확인(사용자 승인 시) |

---

## 16. 모델 학습 모니터링 (제안, 2026-12-10, 구현 범위는 사용자 확인 후)

사용자는 이 모니터를 주로 ML/DL 학습 중에 쓴다. 그래서 학습에 중요한 지표를 1급으로 올린다. 원칙(원격 설치물 없음, 정상 프레임 fork 0, 사용자 세션 불가침)은 그대로 지킨다.

### 16.1 추가 지표

| 묶음 | 지표 | 수집 방법 | 비용 |
|---|---|---|---|
| GPU 상세 | util, **mem 대역폭 util**, VRAM, 온도, **power.draw / power.limit**, **SM 클럭 / 최대 클럭**, **throttle 이유**(thermal, power cap, HW slowdown), 팬 | 기존 `nvidia-smi -lms` coproc의 `--query-gpu` 필드만 늘림 | fork 추가 0 |
| GPU 작업 | GPU별 프로세스(pid, user, VRAM), 명령줄 | `nvidia-smi --query-compute-apps=pid,gpu_uuid,used_memory` 15프레임마다 + `/proc/<pid>/cmdline`·`status` builtin read | 약 30초마다 fork 1 |
| 입력 병목 | 학습 프로세스와 자식(dataloader worker)의 CPU 합, iowait, 디스크 읽기 MB/s | `/proc/<pid>/stat`, `/proc/<pid>/task/*/children`, `/proc/diskstats` builtin read | fork 0 |
| 메모리 위험 | 호스트 RAM·swap, **`/dev/shm` 사용량**(dataloader 공유 메모리), **OOM kill 카운터** | `/proc/meminfo`, 저주기 `df /dev/shm`, `/proc/vmstat`의 `oom_kill` | fork 0(+30초마다 df에 합침) |
| 분산 학습 | NIC별 처리량(기존), **InfiniBand 송수신** | `/sys/class/infiniband/*/ports/*/counters/port_{rcv,xmit}_data` builtin read | fork 0 |
| 학습 진행 (자동 감지만) | **loss, step/s(it/s), step/총 step, ETA**, lr | 설정 없음. GPU 작업 프로세스의 `/proc/<pid>/fd/1`·`fd/2`가 일반 파일이면(nohup, `> train.log`) 그 파일을, 아니면 그 프로세스가 쓰기로 연 `*.log`/`*.txt`와 `cwd`의 `wandb/latest-run/files/output.log`를 후보로 삼는다. probe가 `exec 5<파일`로 한 번 열고 매 프레임 `read -t 0 -u 5`로 새 줄만 읽는다(`tail` fork 없음). tqdm 진행줄과 `loss=0.123` 같은 key=value는 TUI가 파싱한다. 출력이 터미널(pty)뿐이면 사용자 세션을 읽지 않는다는 원칙(§4.5) 때문에 이 지표는 비워 두고 T1·T2 지표만 보여 준다 | fork 0 |

### 16.2 와이어 포맷 추가안
- **T1 구현 (2026-12-10):**
  - `G`: 기존 6필드 뒤에 `mem_util,power_limit,sm_clk,sm_max,throttle_hex,fan`을 덧붙인다(옛 파서와 호환). throttle은 앞 0을 줄여 `0x0004`처럼 보낸다. 시작할 때 `clocks_event_reasons.active`, 안 되면 `clocks_throttle_reasons.active`로 1회 시험 조회하고, 둘 다 실패하면 기존 6필드만 쓴다(필드 하나가 틀리면 nvidia-smi 전체가 실패하므로).
  - `GP -` 다음에 `GP gpu_index pid vram_mib user cmd(≤36자)`: 15프레임마다(드릴다운 중 5프레임마다) `nvidia-smi --query-compute-apps` 1회. `GP -`만 오면 작업 없음. uuid→index는 시작 때 GI 조회에서, uid→이름은 `/etc/passwd`를 builtin read로 1회 읽어 만든다. cmd는 python 인터프리터와 옵션을 떼고 스크립트 basename부터 보낸다. 최대 16줄.
  - `SHM size_kb used_kb`: 같은 `df -lkPT` 한 번에서 tmpfs 중 `/dev/shm`만 뽑는다(fork 추가 0).
  - `OOM count`: 매 프레임 `/proc/vmstat`의 `oom_kill`(builtin read).
- 남은 안: `IO read_kBps write_kBps iowait`, `IB name rx tx`(T2), `TR path_id raw_line(≤60자)`(T3).
- TUI는 `(user, cmd)`가 같은 GPU 프로세스를 한 작업으로 묶는다(DDP rank들). 작업이 있으면 카드가 Training 모드가 되고, 작업 시작·종료와 OOM 증가는 이벤트 줄에 남는다.

### 16.3 화면
- GPU 호스트에서 학습 프로세스가 보이면 카드가 **Training 모드**로 바뀐다: 큰 숫자를 CPU/MEM 대신 **GPU util / VRAM**으로, 아래 줄에 GPU별 미니 게이지와 throttle 표식, 작업명·user·사용 GPU.
- 새 **RUNS** 패널: 작업별 GPU 사용 요약, 로그가 자동 감지되면 step/s·loss 스파크라인, 진행률 바와 ETA.
- 드릴다운에 GPU 탭 강화: GPU별 util·mem_util·power/limit·클럭·온도 히스토리, 그 GPU를 쓰는 프로세스.

### 16.4 학습 알림 (히스테리시스 규칙은 §10.6과 같음)
- **GPU 굶주림:** 학습 프로세스가 있는데 GPU util < 30%가 30초 이상, 동시에 iowait 높거나 dataloader CPU 포화면 "input-bound" 배지.
- **멈춘 학습:** GPU util이 0%로 떨어지고 step 로그가 2분 이상 안 오름.
- **VRAM 95% 이상**, **thermal/power throttle 발생**, **OOM kill 증가**, **`/dev/shm` 90% 이상**.
- 로그가 자동 감지된 경우: **loss NaN/inf**, **step/s 30% 이상 하락**.

### 16.5 설정 없음 (사용자 요구, 2026-12-10)
학습할 때 따로 설정하는 일은 없어야 한다. 학습 프로세스는 `nvidia-smi --query-compute-apps`로 자동으로 찾고, 진행 지표도 위의 자동 감지로만 얻는다. 자동으로 못 찾으면 그 칸은 비워 두고 설정을 요구하지 않는다. `config.toml`은 임계치 조정 같은 선택 사항으로만 남긴다.

### 16.6 단계
- **T1 (작고 안전, 구현 2026-12-10, 실호스트 검증 전):** GPU 상세 필드, throttle, GPU 작업 매핑, OOM·`/dev/shm`, Training 모드 카드.
- **T2:** 입력 병목 휴리스틱(프로세스 트리 CPU, diskstats), InfiniBand, 학습 알림.
- **T3:** 자동 감지된 로그에서 loss·step/s·ETA와 RUNS 패널(감지되는 경우에만 표시).
