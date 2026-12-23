lease=${1:-6} iv=${2:-2} miss=0 first=1 n=-1 drill=0 dn=0 sendI=1 req= nl=$'\n'
monitor_version=${3:?missing rex-monitor version} upgrade=-
stty -echo 2>/dev/null
exec 2>/dev/null
nv_pid= nv_fd= nv_at=0 gi=
trap '[ -n "$nv_pid" ] && kill "$nv_pid" 2>/dev/null' EXIT
trap exit HUP TERM INT
T2= T3= T5=
if command -v timeout >/dev/null; then T2='timeout 2' T3='timeout 3' T5='timeout 5'; fi
read -r host < /proc/sys/kernel/hostname
read -r kern < /proc/sys/kernel/osrelease
host=${host//[^[:graph:]]/?} kern=${kern//[^[:graph:]]/?}
declare -a gpu gat sensors
NV_FAST=index,utilization.gpu,memory.used,memory.total,temperature.gpu
NV_SENSORS= sensor_interval=20

NVB=$NV_FAST,power.draw
NVX=utilization.memory,power.limit,clocks.sm,clocks.max.sm
NVQ=$NVB
nv_start() {
	nv_partial=
	IFS=, read -ra nv_fields <<< "$NVQ"
	eval 'coproc NVS { exec nvidia-smi --query-gpu=$NVQ --format=csv,noheader,nounits -lms 2000; }'
	nv_pid=$NVS_PID nv_fd=${NVS[0]} nv_at=$SECONDS
}

nv_apps() {
	local gu pid mib uid k v a args cmd py cnt=0
	o+="GP -$nl"
	while IFS=, read -r pid gu mib; do
		pid=${pid// /} gu=${gu// /} mib=${mib// /}
		case $pid in '' | *[!0-9]*) continue ;; esac
		((cnt++ < 16)) || break
		uid=? args=()
		while read -r k v _; do
			[ "$k" = Uid: ] && { uid=$v; break; }
		done < "/proc/$pid/status"
		while IFS= read -r -d '' a; do args+=("$a"); done < "/proc/$pid/cmdline"
		cmd=
		if ((${#args[@]})); then
			args[0]=${args[0]##*/} py=0
			case ${args[0]} in python*) py=1 ;; esac
			for a in "${args[@]}"; do
				if ((py == 1)); then
					case $a in python* | -u | -O | -OO | -B | -E | -s | -I) continue ;; -m) cmd+="-m " py=2; continue ;; esac
					a=${a##*/} py=2
				fi
				cmd+="$a "
			done
		fi
		cmd=${cmd% } cmd=${cmd//[^[:print:]]/?}
		uid=${pw[$uid]:-$uid}
		o+="GP ${gx[$gu]:-?} $pid $mib ${uid:0:12} ${cmd:0:36}$nl"
	done < <($T3 nvidia-smi --query-compute-apps=pid,gpu_uuid,used_memory --format=csv,noheader,nounits)
}

if ((BASH_VERSINFO[0] >= 4)) && command -v nvidia-smi >/dev/null; then
	declare -A gx pw
	for q in clocks_event_reasons.active clocks_throttle_reasons.active; do
		if $T5 nvidia-smi --query-gpu=$NVB,$NVX,$q,fan.speed --format=csv,noheader,nounits >/dev/null; then
			NVQ=$NVB,$NVX,$q,fan.speed
			break
		fi
	done
	while IFS=, read -r i name mt uu; do
		i=${i// /} name=${name# } name=${name//[^[:graph:]]/_}
		gi+="GI $i $name ${mt// /}$nl"
		gx[${uu// /}]=$i
	done < <($T5 nvidia-smi --query-gpu=index,name,memory.total,uuid --format=csv,noheader,nounits)
	while IFS=: read -r a _ i _; do pw[$i]=$a; done < /etc/passwd
	# Power and clock queries are expensive on larger GPU fleets.
	if ((${#gx[@]} >= 4)); then
		NV_SENSORS=index,${NVQ#"$NV_FAST,"}
		IFS=, read -ra sensor_fields <<< "$NV_SENSORS"
		NVQ=$NV_FAST
	fi
	nv_start
fi

nv_sensors() {
	local idx data
	local -a fields
	sensors=()
	while IFS=, read -r idx data; do
		[[ $idx =~ ^(0|[1-9][0-9]*)$ ]] || continue
		IFS=, read -ra fields <<< "$data"
		((${#fields[@]} + 1 == ${#sensor_fields[@]})) || continue
		sensors[idx]=,${data// /}
	done < <($T3 nvidia-smi --query-gpu="$NV_SENSORS" --format=csv,noheader,nounits)
	sensor_at=$SECONDS
}

# Bash 3 lacks mapfile. Keep CPU-only monitoring available on older hosts.
proc_rows() {
	local line
	if ((BASH_VERSINFO[0] >= 4)); then
		mapfile -t -n "${1:-0}" rows
	else
		rows=()
		while IFS= read -r line; do
			rows+=("$line")
			[[ $1 == 1 ]] && break
		done
	fi
}

proc_stats() {
	local ncpu=0 k= kn=0 c u ni s id io irq sirq st line ifc
	# Read procfs in blocks. Only metadata and detail frames need per-core rows.
	local -a rows
	local LC_ALL=C
	if ((sendI || drill)); then
		proc_rows < /proc/stat
	else
		proc_rows 1 < /proc/stat
	fi
	for line in "${rows[@]}"; do
		[[ $line == cpu* ]] || break
		set -- $line
		case $1 in
		cpu) o+="C $2 $3 $4 $5 $6 $7 $8 $9$nl" ;;
		cpu*)
			ncpu=$((ncpu + 1))
			if ((drill)); then
				c=$1 u=$2 ni=$3 s=$4 id=$5 io=$6 irq=$7 sirq=$8 st=$9
				k+=" ${c#cpu} $((u + ni + s + id + io + irq + sirq + st)) $((id + io))"
				if ((++kn == 3)); then o+="K$k$nl" k= kn=0; fi
			fi
			;;
		esac
	done
	[ -n "$k" ] && o+="K$k$nl"
	if ((sendI)); then
		o+="I $host $kern $ncpu ${BASH_VERSION%%(*}$nl$gi"
		sendI=0
	fi
	local mt=0 ma=0 st=0 sf=0 mb=0 mc=0
	proc_rows < /proc/meminfo
	for line in "${rows[@]}"; do
		set -- $line
		case $1 in
		MemTotal:) mt=$2 ;; MemAvailable:) ma=$2 ;; Buffers:) mb=$2 ;; Cached:) mc=$2 ;; SwapTotal:) st=$2 ;; SwapFree:) sf=$2; break ;;
		esac
	done
	o+="M $mt $ma $st $sf $mb $mc$nl"
	local l1 l5 l15 tasks up
	read -r l1 l5 l15 tasks _ < /proc/loadavg
	read -r up _ < /proc/uptime
	o+="L $l1 $l5 $l15 $tasks${nl}U $up$nl"
	proc_rows < /proc/net/dev
	for line in "${rows[@]}"; do
		[[ $line == *:* ]] || continue
		ifc=${line%%:*} ifc=${ifc// /}
		case $ifc in lo | veth* | docker* | br-* | virbr* | cni* | flannel* | cali* | tun* | tap* | tailscale*) continue ;; esac
		set -- ${line#*:}
		o+="NET $ifc $1 $9$nl"
	done
	local oom_re=$'\noom_kill ([0-9]+)'
	[[ $(</proc/vmstat) =~ $oom_re ]] && o+="OOM ${BASH_REMATCH[1]}$nl"
}

frame() {
	n=$((n + 1))
	local o=$'\e[H\e[2J\e[3J'"N $n rm=$monitor_version upgrade=$upgrade $req$nl"
	proc_stats
	if ((n % 15 == 0 || (drill && (n - dn) % 5 == 0))); then
		local size used mnt ty
		{
			read -r _
			while read -r _ ty size used _ _ mnt; do
				case $mnt in /snap/* | /boot/efi | /var/lib/docker/*) continue ;; esac
				if [ "$ty" = tmpfs ]; then
					[ "$mnt" = /dev/shm ] && o+="SHM $size $used$nl"
					continue
				fi
				mnt=${mnt//[^[:print:]]/?} mnt=${mnt// /\\040}
				o+="D $mnt $size $used$nl"
			done
		} < <($T3 df -lkPT -x devtmpfs -x squashfs -x overlay -x efivarfs)
		[ -n "$nv_pid" ] && nv_apps
	fi
	if [ -n "$nv_pid" ]; then
		if kill -0 "$nv_pid" 2>/dev/null; then
			local g idx
			local -a fields
			while :; do
				# Timed reads can consume a prefix even when they time out.
				g=
				if ! IFS= read -t 0.05 -r -u "$nv_fd" g; then
					nv_partial+=$g
					break
				fi
				g=$nv_partial$g nv_partial=
				g=${g// /} g=${g//0x000000000000/0x}
				IFS=, read -ra fields <<< "$g"
				(( ${#fields[@]} == ${#nv_fields[@]} )) || continue
				idx=${fields[0]}
				[[ $idx =~ ^(0|[1-9][0-9]*)$ ]] || continue
				gpu[idx]=$g gat[idx]=$SECONDS
			done
			if [[ -n $NV_SENSORS ]] && ((n == 0 || SECONDS - sensor_at >= sensor_interval || (drill && (n - dn) % 5 == 0))); then
				nv_sensors
			fi
			for i in "${!gpu[@]}"; do
				(( SECONDS - gat[i] <= 10 )) || continue
				g=${gpu[i]}
				if [[ -n $NV_SENSORS ]]; then g+=${sensors[i]:-,N/A}; fi
				o+="G $g $((SECONDS - gat[i]))$nl"
			done
		else
			o+="G! dead$nl"
			if ((SECONDS - nv_at >= 60)); then
				gpu=() gat=()
				nv_start
			fi
		fi
	fi
	if ((drill && (n - dn) % 5 == 0)); then
		local cnt=0 pid user pc pm rss args
		while read -r pid user pc pm rss args; do
			((cnt++ < 12)) || break
			user=${user//[^[:graph:]]/?} args=${args//[^[:print:]]/?}
			o+="P $pid $user $pc $pm $rss ${args:0:30}$nl"
		done < <($T2 ps -eo pid=,user:12=,pcpu=,pmem=,rss=,args= --sort=-pcpu)
	fi
	printf '%sEND %s\n' "$o" "$n"
}

frame
while :; do
	IFS= read -t "$((first ? 1 : iv))" -r line
	rc=$? first=0
	if ((rc == 0)); then
		miss=0
		line=${line//$'\e'\[200~/} line=${line//$'\e'\[201~/}
		req=${line//[^[:print:]]/}
		for tok in $req; do
			case $tok in
			upgrade=*) [[ ${tok#upgrade=} =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] && upgrade=${tok#upgrade=} ;;
			d) ((drill)) || dn=$((n + 1)); drill=1 ;;
			n) drill=0 ;;
			i) sendI=1 ;;
			L[0-9]*) lease=${tok#L} ;;
			T[0-9]*) iv=${tok#T} ;;
			esac
		done
	elif ((rc > 128)); then
		((++miss * iv >= lease)) && exit
	else
		exit
	fi
	frame
done
