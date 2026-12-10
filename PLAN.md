# rex-monitor 프로젝트 설계 및 구현 계획 (`PLAN.md`)

> **스택:** Rust (`tokio` + `ratatui` + `crossterm`) + Rex Lua (Lua 5.1)  
> **목표:** Rex CLI 환경에서 다수의 원격 호스트(Linux / macOS / Tailscale SSH)의 리소스 상태를 별도 원격 에이전트 없이 한눈에 실시간 모니터링하고 즉시 제어할 수 있는 통합 플러그인 구축

---

## 1. 프로젝트 목표 및 개요

### 1.1 배경 및 문제 정의
Rex(Superlogical)는 로컬 UI 클라이언트(`libghostty` 기반)와 원격/로컬 `rex server` 데몬을 통합하는 멀티호스트 터미널 환경입니다. 여러 대의 원격 개발 서버·GPU 노드·맥 스튜디오 등에 동시에 접속해 작업할 때, 각 호스트의 CPU/메모리/디스크/네트워크/GPU 상태를 한눈에 파악하고 이상 징후가 있는 호스트로 즉시 점프할 수 있는 통합 대시보드가 필요합니다.

### 1.2 핵심 목표
- **Zero-Dependency 원격 수집:** 원격 호스트에 `node_exporter`, Python, 별도 에이전트 바이너리를 설치하지 않고 표준 POSIX 셸 + OS 내장 인터페이스(`/proc`, `vm_stat`, `sysctl`, `df`, `netstat`, `nvidia-smi`, `ioreg`)만으로 메트릭 수집
- **단일 바이너리 고성능 TUI:** Rust(`tokio` + `ratatui`) 기반 단일 바이너리로 수십 대 호스트를 병렬·비동기 수집하며, 제로에 가까운 메모리 오버헤드와 즉각적인 UI 반응성 보장
- **네이티브 Rex 워크플로우 통합:** Rex Lua 플러그인(`resource_monitor.lua`)을 통해 키바인딩 한 번으로 플로팅 오버레이 대시보드(`rex.session.new_layer`)를 띄우거나, `rex.ui.pick`으로 캐시된 스냅샷을 빠르게 조회해 해당 호스트 셸로 즉시 이동
- **견고한 장애 내성:** SSH 행(hang) 방지(`BatchMode=yes`), macOS 소켓 경로 제한 회피(`%C`), 호스트별 상태 머신(`CONNECTING → ONLINE → DEGRADED → STALE → OFFLINE`)과 지수 백오프 재연결 지원

---

## 2. 2-Layer 아키텍처 (Rex Lua + Rust 단일 바이너리)

Rex의 임베디드 Lua 5.1 런타임(`~/.config/rex/init.lua`)은 **액션 기반(Action-driven)**으로 동작하며 다음과 같은 제약이 있습니다:
- `os.execute` / `io.popen`이 보안상 차단되어 있고 `rex.exec`는 종료까지 블로킹되는 요청-응답 방식
- 백그라운드 타이머(`setInterval`), 비동기 스트리밍 파이프, 커스텀 상태바/캔버스 드로잉 API 미제공

따라서 Rex 공식 생태계(`rex-extensions`) 패턴에 부합하는 **2-Layer 하이브리드 아키텍처**를 채택합니다.

```mermaid
flowchart LR
    User["Rex 키바인딩 / 커맨드 팔레트"] --> Lua["Layer 1: lua/resource_monitor.lua\n(Rex Lua 5.1 플러그인)"]
    Lua -->|"모드 A: rex.session.new_layer\n또는 new_window"| Bin["Layer 2: rex-monitor\n(Rust tokio + ratatui 단일 바이너리)"]
    Lua -->|"모드 B: rex.ui.pick\n(캐시 JSON 읽기 + 즉시 점프)"| Picker["네이티브 호스트 피커 & SSH 점프"]

    Bin --> Discovery["호스트 자동 탐색\n(rex hosts list + init.lua + ~/.ssh/config)"]
    Bin --> Engine["tokio 비동기 수집 엔진\n(영구 SSH 스트리밍 / ControlMaster 폴링)"]
    Bin --> UI["ratatui TUI 대시보드\n(테이블 / Sparkline / 드릴다운)"]
    Bin -->|"원자적 스냅샷 쓰기 (Atomic rename)"| Cache["/tmp/rex-monitor-state.json"]
    Cache --> Lua

    Engine --> H1["Remote Host 1 (Linux /proc)"]
    Engine --> H2["Remote Host 2 (macOS sysctl/vm_stat)"]
    Engine --> H3["Remote Host N (Tailscale / SSH)"]
```

### Layer 1: Rex Lua 플러그인 (`lua/resource_monitor.lua`)
- `~/.config/rex/init.lua`에서 `dofile` 또는 `require`로 로드 (`rex config check && rex config reload`로 반영)
- `rex.action`으로 액션 등록 (`resource_monitor_open`, `resource_monitor_tab`, `resource_monitor_pick` — 규칙상 소문자/숫자/`_`만 사용)
- `rex.bind`로 단축키 바인딩 (예: `ctrl+b>m` 플로팅 대시보드, `ctrl+b>M` 빠른 호스트 피커)
- **모드 A (실시간 통합 대시보드):** `rex.session.new_layer` (예: `bounds = { x = 0.08, y = 0.08, w = 0.84, h = 0.84 }, focus = true`) 또는 `rex.session.new_window` 내부에 `com.superlogical.terminal.shell` 블록을 생성해 `rex-monitor` Rust 바이너리 실행
- **모드 B (빠른 스냅샷 & 드릴다운 피커):** `rex.exec`로 캐시 JSON(`/tmp/rex-monitor-state.json`)을 읽거나 `rex-monitor --snapshot-json`을 단발 호출해 `rex.ui.pick`으로 각 호스트의 CPU/RAM/상태 요약을 표시하고, 선택 시 해당 호스트에 바로 셸 연결

### Layer 2: Rust 단일 바이너리 (`rex-monitor`)
- **`tokio` 비동기 런타임:** 호스트당 독립 태스크(`tokio::spawn`)로 SSH 스트리밍 또는 ControlMaster 폴링 수행. `mpsc` 채널로 메트릭 이벤트를 중앙 상태 스토어로 전달하여 UI 스레드 블로킹 원천 차단
- **`ratatui` + `crossterm` TUI 렌더러:** 캐시된 인메모리 상태(고정 크기 링버퍼 포함)를 60fps 이하 이벤트 기반/틱 기반으로 O(1) 렌더링
- **CLI 모드 지원:**
  - `rex-monitor` (기본): 실시간 TUI 대시보드 실행 + 주기적 캐시 JSON 원자적 갱신
  - `rex-monitor --snapshot-json`: 단발 수집 후 JSON 출력 (Lua `rex.ui.pick` 폴백 및 스크립트 연동용)
  - `rex-monitor --hosts <alias1,alias2>` / `--group <name>`: 특정 호스트·그룹 필터링
  - `rex-monitor --config <path>`: 사용자 정의 설정 파일 지정

---

## 3. 제안 레포/크레이트 디렉터리 구조

```text
rex-monitor/
├── Cargo.toml                     # Rust 크레이트 매니페스트 (tokio, ratatui, crossterm, serde, clap 등)
├── Cargo.lock
├── README.md                      # 설치, Rex init.lua 연동 가이드, 키바인딩 요약
├── PLAN.md                        # 프로젝트 설계 및 마일스톤 문서 (본 문서)
├── .gitignore                     # Rust (/target, *.rs.bk 등) 및 OS 파일 제외
├── config.example.toml            # 선택적 사용자 설정 예시 (임계치, 그룹, 폴링 주기, 호스트 오버라이드)
├── lua/
│   └── resource_monitor.lua       # Rex CLI Lua 5.1 플러그인 (rex.action, rex.bind, new_layer, ui.pick)
├── src/
│   ├── main.rs                    # CLI 인자 파싱(clap), 실행 모드 분기(TUI vs --snapshot-json)
│   ├── config.rs                  # 설정 로더 (TOML + CLI 플래그 병합, 임계치/주기 기본값)
│   ├── discovery/
│   │   ├── mod.rs                 # 호스트 목록 병합·중복 제거·우선순위 결정
│   │   ├── rex_cli.rs             # `rex hosts list` 출력 파싱
│   │   ├── rex_lua.rs             # `~/.config/rex/init.lua` 내 `rex.host{ ... }` 선언 파싱
│   │   └── ssh_config.rs          # `~/.ssh/config` `Host` 블록 파싱 (와일드카드 `*` 제외)
│   ├── probe/
│   │   ├── mod.rs                 # OS 자동 분기 POSIX 셸 프로브 생성기 & KEY=VALUE 파서
│   │   ├── linux.rs               # Linux `/proc/stat`, `/proc/meminfo`, `/proc/net/dev`, `df`, `nvidia-smi` 계산
│   │   ├── macos.rs               # macOS `vm_stat`, `sysctl`, `netstat -ibn`, `iostat`/`ps`, `ioreg` 계산
│   │   └── drilldown.rs           # 드릴다운 전용 프로브 (코어별 CPU, 마운트별 디스크, Top 프로세스 `ps`)
│   ├── collector/
│   │   ├── mod.rs                 # 수집기 오케스트레이터, 동시성 제한(Semaphore), 적응형 주기 제어
│   │   ├── ssh_stream.rs          # 영구 SSH 스트리밍 루프 (`while true; ...; printf "END\n" || exit 0`)
│   │   ├── ssh_poll.rs            # ControlMaster 단발 폴링 폴백 (`ControlPath=~/.ssh/rex-mon-%C`)
│   │   └── state_machine.rs       # CONNECTING/ONLINE/DEGRADED/STALE/OFFLINE 전이 & 지수 백오프+jitter
│   ├── model/
│   │   ├── mod.rs                 # HostInfo, MetricSample, HostState, FleetSummary
│   │   ├── ring_buffer.rs         # 제로 할당 고정 크기 링버퍼 (기본 60샘플 = 2분 @ 2s)
│   │   └── cache.rs               # `/tmp/rex-monitor-state.json` 원자적 직렬화/역직렬화
│   └── ui/
│       ├── mod.rs                 # ratatui 이벤트 루프, 터미널 raw mode 안전 복구(Drop guard)
│       ├── overview.rs            # 메인 Overview 테이블, Sparkline, 임계치 색상, Fleet 요약 헤더
│       ├── drilldown.rs           # 호스트 상세 드릴다운 뷰 (코어별/마운트별/Top 프로세스)
│       ├── input.rs               # 키바인딩 핸들러 (정렬/필터/일시정지/강제갱신/드릴다운/점프)
│       └── theme.rs               # 색상 팔레트 및 임계치 스타일 (`<70%`, `70~85%`, `>85%`)
└── tests/
    ├── probe_parser_tests.rs      # Linux/macOS 실제 샘플 출력 픽스처 기반 파서 & 델타 계산 단위 테스트
    ├── discovery_tests.rs         # `rex hosts list` / `init.lua` / `~/.ssh/config` 파싱·병합 테스트
    └── state_machine_tests.rs     # 상태 전이, 백오프, 링버퍼 경계 조건, 카운터 wrap-around 테스트
```

### 주요 Rust 의존성 (`Cargo.toml` 계획)
- **비동기 런타임:** `tokio` (`rt-multi-thread`, `macros`, `process`, `io-util`, `time`, `sync`, `signal`)
- **TUI 렌더링:** `ratatui`, `crossterm`
- **직렬화 / 설정 / CLI:** `serde`, `serde_json`, `toml`, `clap` (`derive`)
- **에러 & 로깅:** `anyhow`, `thiserror`, `tracing`, `tracing-subscriber` (파일 로깅으로 TUI 화면 오염 방지)
- **기타 유틸:** `rand` (백오프 jitter), `dirs` (홈 디렉터리 경로 해석)

---

## 4. 원격 호스트 자동 탐색 전략

사용자가 별도 인벤토리를 수동 관리하지 않아도 Rex 환경에 등록된 모든 호스트를 자동으로 수집 대상으로 인식합니다.

### 4.1 3단계 탐색 소스 및 병합 우선순위
1. **`rex hosts list` (1순위 — 가장 신뢰도 높은 런타임 소스)**
   - `tokio::process::Command::new("rex").args(["hosts", "list"])` 실행 (로컬 환경에서 `--json` 플래그 지원 여부 확인 후 JSON 우선, 미지원 시 텍스트 테이블 파서 적용)
   - 라벨(alias), 엔드포인트(`ssh://user@host[:port]`, `*.ts.net`), 상태 정보 추출
2. **`~/.config/rex/init.lua` 내 `rex.host{ ... }` 블록 (2순위 — 선언적 소스)**
   - `rex.host{ label = "devbox", endpoints = { "ssh://user@192.168.0.50", "build.example.ts.net" } }` 패턴을 안전하게 정적 파싱
   - `rex hosts list`에서 누락되었거나 아직 서버에 리로드되지 않은 선언 호스트 보완
3. **`~/.ssh/config` (3순위 — 선택적 확장 소스, 기본 활성화 / 설정으로 비활성화 가능)**
   - `Host <alias>` 블록 파싱 (`Host *` 및 `?`, `*` 포함 와일드카드 패턴은 자동 제외)
   - `HostName`, `User`, `Port`, `IdentityFile`, `ProxyJump` 메타데이터 보조 참조 (`ssh <alias>` 호출 시 OpenSSH가 자체 해석하므로 중복 지정 최소화)

### 4.2 엔드포인트 정규화 및 그룹/태그
- 동일 호스트(라벨 또는 `user@host:port` 일치)는 우선순위에 따라 병합
- `ssh://user@host:2222` → SSH 접속 인자(`-p 2222 user@host`)로 자동 변환
- Tailscale 호스트(`*.ts.net`)는 OpenSSH / Tailscale SSH와 호환되도록 그대로 호스트명으로 전달
- 선택적 `config.toml`에서 호스트별 `group`(예: `prod`, `gpu`, `mac`), 숨김(`ignore = true`), 별칭 재정의 지원

---

## 5. Zero-Dependency 리소스 수집 프로브, SSH 전략 & 상태 머신

### 5.1 OS 자동 분기 프로브 (`case $(uname -s) in ...`)
**핵심 원칙:** 단일 프로브 내부에서 `sleep 1`을 실행하지 않고 **누적 카운터 + 타임스탬프**만 delimiter-safe `KEY=VALUE` 평문으로 출력한 뒤, Rust 수집기에서 직전 틱과의 델타(delta)를 계산합니다. 이를 통해 멀티플렉싱된 SSH 기준 틱당 지연을 **10~30ms**로 유지합니다.

| 메트릭 | Linux (`/proc` + POSIX `df`) | macOS (`Darwin`) | 델타 / 계산 주의사항 |
|---|---|---|---|
| **CPU** | `head -n1 /proc/stat` (`user nice sys idle iowait irq softirq steal`) | 스트리밍: `iostat -w <N>` / 단발: `ps -A -o %cpu` ÷ `sysctl -n hw.ncpu` | Linux: `100 * (dTotal - dIdle) / dTotal` (`idle_all = idle + iowait`). 카운터 리셋/음수 델타는 `0`으로 클램프 |
| **RAM** | `/proc/meminfo` (`MemTotal`, `MemAvailable`, `SwapTotal`, `SwapFree`) | `sysctl -n hw.memsize` + `vm_stat` (헤더에서 page size 동적 파싱) | Linux: `used = Total - Available` (구커널 폴백 `Free+Buffers+Cached`). macOS: `(active + wired + occupied_by_compressor) * pagesize` (Activity Monitor 일치) |
| **Load / Uptime** | `/proc/loadavg`, `/proc/uptime` | `sysctl -n vm.loadavg kern.boottime` | 1m / 5m / 15m load 및 가동 시간(일/시간) |
| **Network** | `/proc/net/dev` (`lo:` 제외 RX `$2`, TX `$10` 합계) | `netstat -ibn` (`lo` 제외 및 `$4~/Link/` 필터링, RX `$7`, TX `$10`) | macOS `$4~/Link/` 필터로 IPv4/IPv6 중복 집계 원천 방지. Rust에서 B/s 델타 계산 |
| **Disk (저주기 30~60s)** | `df -kP /` (가상 FS `tmpfs,devtmpfs,squashfs` 제외) | `df -kP /` (APFS 컨테이너 공유 주의) | 30~60초 주기로만 수집하여 I/O 오버헤드 최소화 |
| **GPU (옵션, 1회 캐싱)** | `nvidia-smi --query-gpu=utilization.gpu,memory.used,memory.total,temperature.gpu --format=csv,noheader,nounits` | Apple Silicon(`sudo` 불필요): `ioreg -rc IOAccelerator -d 1` (`"Device Utilization %"`) | 최초 접속 시 지원 여부(`caps.has_gpu`) 1회 탐색 후 캐싱 |

### 5.2 SSH 수집 전략 (영구 스트리밍 우선 + ControlMaster 폴백)
Rust `tokio::process`는 비동기 라인 버퍼 파이프(`BufReader::lines()`)와 자식 프로세스 정리(`kill_on_drop(true)`)를 네이티브로 지원하므로 **영구 스트리밍 루프를 1순위**로 사용합니다.

1. **1순위 — 영구 스트리밍 루프 (`ssh_stream.rs`):**
   - 호스트당 SSH 채널 1개에서 원격 POSIX 루프 실행:
     ```sh
     trap 'exit 0' PIPE HUP TERM INT
     while true; do
       <os_probe_commands>
       printf "END\n" || exit 0
       sleep 2
     done
     ```
   - `END` 마커 단위로 프레임 파싱 → 지연시간·원격 CPU 오버헤드 최저, macOS(`iostat`)에도 최적
   - 로컬 프로세스 종료 시 `kill_on_drop(true)` + 원격 `trap` 및 `printf || exit 0`으로 고아 프로세스 방지
2. **2순위 — ControlMaster 단발 폴링 (`ssh_poll.rs`):**
   - `--snapshot-json` 단발 모드 또는 스트리밍 비활성화/폴백 시 사용
   - `tokio::sync::Semaphore`로 동시 실행 프로브 상한(기본 12개) 제한 + 호스트별 `in_flight` 가드로 느린 호스트 프로브 누적 차단
3. **필수 SSH 안전 옵션 (공통 적용):**
   ```text
   -T
   -o BatchMode=yes
   -o ControlMaster=auto
   -o ControlPath=~/.ssh/rex-mon-%C
   -o ControlPersist=300
   -o ConnectTimeout=3
   -o ServerAliveInterval=5
   -o ServerAliveCountMax=2
   ```
   - `BatchMode=yes`: 비밀번호/알 수 없는 호스트키 프롬프트로 인한 무한 행(hang) 방지
   - `%C` 해시: macOS Unix 도메인 소켓 경로 104바이트 제한 회피

### 5.3 적응형 수집 주기 & 상태 머신
- **적응형 주기:**
  - TUI 포그라운드 활성: `2s` (fast metrics) / `30~60s` (disk, OS/코어/GPU 메타데이터)
  - 일시정지(`p`) 또는 백그라운드 캐시 모드: `10~30s` 또는 일시 중단
- **호스트 상태 머신 (`state_machine.rs`):**
  ```mermaid
  stateDiagram-v2
      [*] --> CONNECTING
      CONNECTING --> ONLINE: 정상 프레임 수신 (RTT 양호)
      ONLINE --> DEGRADED: 높은 RTT (>1500ms) 또는 일부 메트릭 파싱 실패
      DEGRADED --> ONLINE: 정상 복귀
      ONLINE --> STALE: 연속 2틱 누락 (마지막 값 흐리게 표시 + 경과시간)
      DEGRADED --> STALE: 연속 2틱 누락
      STALE --> ONLINE: 프레임 복구
      STALE --> OFFLINE: 타임아웃 초과 / SSH 종료
      CONNECTING --> OFFLINE: 초기 접속 실패
      OFFLINE --> CONNECTING: 지수 백오프 재시도 (2s→4s→8s→16s→60s + jitter)
  ```

---

## 6. TUI 대시보드 UX & Rex `rex.ui.pick` 연동

### 6.1 Overview 테이블 레이아웃 (기본 화면)
```text
 rex-monitor  [3/4 online | max CPU 88% gpu-node-01 | avg RAM 54%]   2s  Sort: CPU↓  Filter: all
──────────────────────────────────────────────────────────────────────────────────────────────────
 HOST             OS      CPU (2m)            RAM                LOAD         NET (↓ / ↑)      DISK   GPU   UP
 ● gpu-node-01    Linux   88% ▅▆▇▇████ [!]    48.1 / 64.0 GiB    8.10 7.45     2.1M / 0.8M     81%   94%    3d
 ● prod-api-1     Linux   42% ▂▃▄▃▅▆▅▄        12.4 / 32.0 GiB    1.42 1.20    14.2M / 3.1M     68%    -     14d
 ● mac-studio     macOS   19% ▁▂▁▂▃▂▁▂        26.0 / 64.0 GiB    2.05 1.98     0.5M / 0.2M     52%   31%    7d
 ○ edge-pi        Linux   STALE (18s)         -                  -            -                -      -     -
──────────────────────────────────────────────────────────────────────────────────────────────────
 [↑/↓] Select  [Enter] Drill-down  [o] Open Shell  [s] Sort  [/] Filter  [p] Pause  [r] Refresh  [q] Quit
```

### 6.2 시각화 규칙
- **Sparkline:** 고정 크기 링버퍼(`N = 60`, 2초 × 60 = 최근 2분)를 8단계 유니코드 블록(`▁▂▃▄▅▆▇█`)으로 렌더링 (CPU/RAM은 `[0, 100]` 고정 스케일, Net/Load는 슬라이딩 윈도우 최대치 기준)
- **임계치 색상:**
  - `< 70%`: 녹색 (`Green`)
  - `70% ~ 85%`: 황색 (`Yellow`)
  - `> 85%`: 적색 (`Red`) + `[!]` 강조 배지
  - `STALE` / `OFFLINE`: 흐린 회색(`DarkGray`) + 마지막 수신 이후 경과 시간 표시
- **상태 전이 배지:** `ONLINE → OFFLINE` 또는 임계치 초과 발생 시 상단 알림 배너에 최근 이벤트 표시

### 6.3 드릴다운 뷰 (`Enter`)
선택한 호스트에 대해 온디맨드 드릴다운 프로브를 실행하여 상세 패널 표시:
- **코어별 CPU 사용률** (Linux `/proc/stat` `cpu0..N`, macOS 코어 요약)
- **마운트별 디스크 사용량** (`df -hP` 주요 마운트 포인트)
- **Top 프로세스 목록** (`ps -eo pid,pcpu,pmem,comm --sort=-pcpu | head -n 10` / macOS `ps -Arco pid,%cpu,%mem,comm | head -n 10`)
- **호스트 메타데이터** (OS/커널 버전, RTT ms, SSH 상태, GPU 상세 온도/VRAM)

### 6.4 키바인딩 표
| 키 | 동작 |
|---|---|
| `j` / `k` 또는 `↑` / `↓` | 호스트 선택 이동 |
| `Enter` | 선택한 호스트 드릴다운 뷰 토글 |
| `o` | 선택한 호스트로 즉시 Rex 셸/세션 열기 (`rex` 연동) |
| `s` | 정렬 기준 순환 (Host / CPU↓ / RAM↓ / Load↓ / Net↓) |
| `/` | 호스트명 또는 그룹 필터 입력 (`Esc`로 해제) |
| `p` | 수집 일시정지 / 재개 토글 |
| `r` | 전체 호스트 즉시 강제 갱신 (OFFLINE 호스트 백오프 리셋 포함) |
| `q` / `Esc` | 드릴다운 닫기 또는 플로팅 레이어 종료 |

### 6.5 Rex Lua 플러그인 (`lua/resource_monitor.lua`) & `rex.ui.pick` 연동
- **`resource_monitor_open` (`ctrl+b>m`):** `rex.session.new_layer`로 중앙 플로팅 오버레이(`84% × 84%`)를 띄워 `rex-monitor` 실행
- **`resource_monitor_tab` (`ctrl+b>t` 등 선택):** 상시 모니터링 전용 탭(`rex.session.new_window`) 열기
- **`resource_monitor_pick` (`ctrl+b>M`):**
  1. `/tmp/rex-monitor-state.json` 캐시가 신선하면(예: 15초 이내) 즉시 `rex.json.decode`로 로드, 없거나 만료되었으면 `rex.exec({ "rex-monitor", "--snapshot-json" })` 실행
  2. `rex.ui.pick`에 각 호스트를 `{ id = host.alias, title = "● prod-api-1  CPU 42%  RAM 39%", subtitle = "Linux · 14ms · load 1.42" }` 형식으로 표시
  3. 사용자가 호스트를 선택하면 새 윈도우/분할 셸로 해당 호스트 SSH 세션 즉시 오픈

---

## 7. 단계별 구현 마일스톤 (Phase 1~4) 및 테스트/검증 계획

### Phase 1 — 코어 스캐폴딩, 호스트 탐색 & 프로브 파서 (기반 구축)
- [ ] `Cargo.toml` 초기화 및 모듈 골격(`config`, `discovery`, `probe`, `model`, `collector`, `ui`) 생성
- [ ] 로컬 환경 확인: 설치된 `rex` 버전 및 `rex hosts list` 실제 출력 포맷 확인
- [ ] 3단계 호스트 자동 탐색기 구현 (`rex hosts list` + `init.lua` `rex.host` + `~/.ssh/config`)
- [ ] Linux/macOS Zero-dependency 프로브 스크립트 생성기 및 `KEY=VALUE` 파서·델타 계산기 구현
- [ ] 제로 할당 링버퍼(`ring_buffer.rs`) 및 상태 머신(`state_machine.rs`) 구현

### Phase 2 — 비동기 SSH 수집 엔진 & 스냅샷 캐시
- [ ] `tokio` 기반 영구 SSH 스트리밍 수집기(`ssh_stream.rs`) 및 ControlMaster 단발 폴링 폴백(`ssh_poll.rs`) 구현
- [ ] 필수 SSH 안전 옵션(`BatchMode=yes`, `ControlPath=~/.ssh/rex-mon-%C`, 타임아웃) 및 `in_flight`/동시성 제한 적용
- [ ] `/tmp/rex-monitor-state.json` 원자적(temp file + rename) 쓰기 및 `rex-monitor --snapshot-json` CLI 모드 완성
- [ ] 고아 원격 프로세스 방지 검증 (로컬 강제 종료/`SIGINT`/`SIGTERM` 시 원격 루프 즉시 종료 확인)

### Phase 3 — `ratatui` TUI 대시보드 & 드릴다운
- [ ] Overview 테이블, Fleet 요약 헤더, 링버퍼 기반 Sparkline, 임계치 색상 구현
- [ ] 키바인딩(`j/k`, `s` 정렬, `/` 필터, `p` 일시정지, `r` 강제 갱신, `q` 종료) 구현
- [ ] `Enter` 드릴다운 뷰(코어별 CPU, 마운트별 디스크, Top 프로세스) 및 `o` 셸 점프 연동
- [ ] GPU 메트릭(`nvidia-smi`, macOS `ioreg`) 자동 감지 및 표시

### Phase 4 — Rex Lua 플러그인 통합, 패키징 & 최종 검증
- [ ] `lua/resource_monitor.lua` 작성 (`resource_monitor_open`, `resource_monitor_tab`, `resource_monitor_pick`)
- [ ] `rex config check && rex config reload` 검증 및 플로팅 레이어 / `rex.ui.pick` E2E 동작 확인
- [ ] `README.md`에 설치(`cargo install --path .`), `~/.config/rex/init.lua` 연동 예시, 키바인딩 및 트러블슈팅 문서화

### 테스트 및 검증 계획
1. **단위 테스트 (`cargo test`):**
   - Linux(`/proc/stat`, `/proc/meminfo`, `/proc/net/dev`, `df`, `nvidia-smi`) 및 macOS(`vm_stat`, `sysctl`, `netstat -ibn`, `ioreg`) 실제 캡처 픽스처 기반 파서 정확도 테스트
   - CPU/Net 카운터 델타 계산, 카운터 wrap-around/리셋 시 `0` 클램핑, macOS `vm_stat` 페이지 크기 가변(4KB/16KB Apple Silicon) 처리 검증
   - `rex hosts list`, `init.lua` `rex.host`, `~/.ssh/config`(와일드카드 제외) 파싱 및 병합 우선순위 테스트
   - 상태 머신 전이(`CONNECTING → ONLINE → DEGRADED → STALE → OFFLINE`), 지수 백오프 상한(60s), 링버퍼 순환 테스트
2. **통합 및 장애 주입 테스트:**
   - 도달 불가능 호스트 / 비밀번호 요구 호스트 대상 `BatchMode=yes` 즉시 실패(행 없음) 확인
   - 긴 호스트명 환경에서 `ControlPath=~/.ssh/rex-mon-%C` 소켓 생성 정상 동작 확인
   - TUI 종료(`q`, `Ctrl+C`) 후 원격 호스트에 잔존하는 프로브 프로세스 0개 확인
3. **Rex E2E 검증:**
   - `rex config check` 통과, `ctrl+b>m` 플로팅 레이어 오픈/닫기, `ctrl+b>M` `rex.ui.pick` 캐시 로드 및 선택 호스트 점프 확인
