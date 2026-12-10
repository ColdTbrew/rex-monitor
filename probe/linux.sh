lease=${1:-6} iv=${2:-2} miss=0 first=1 n=-1 drill=0 dn=0 sendI=1 req= nl=$'\n'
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
declare -a gpu gat

nv_start() {
	eval 'coproc NVS { exec nvidia-smi --query-gpu=index,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw --format=csv,noheader,nounits -lms 2000; }'
	nv_pid=$NVS_PID nv_fd=${NVS[0]} nv_at=$SECONDS
}

if ((BASH_VERSINFO[0] >= 4)) && command -v nvidia-smi >/dev/null; then
	while IFS=, read -r i name mt; do
		name=${name# } name=${name//[^[:graph:]]/_}
		gi+="GI ${i// /} $name ${mt// /}$nl"
	done < <($T5 nvidia-smi --query-gpu=index,name,memory.total --format=csv,noheader,nounits)
	nv_start
fi

frame() {
	n=$((n + 1))
	local o=$'\e[H\e[2J\e[3J'"N $n $req$nl" ncpu=0 k= kn=0 c u ni s id io irq sirq st line ifc
	while read -r c u ni s id io irq sirq st _; do
		case $c in
		cpu) o+="C $u $ni $s $id $io $irq $sirq $st$nl" ;;
		cpu*)
			ncpu=$((ncpu + 1))
			if ((drill)); then
				k+=" ${c#cpu} $((u + ni + s + id + io + irq + sirq + st)) $((id + io))"
				if ((++kn == 3)); then o+="K$k$nl" k= kn=0; fi
			fi
			;;
		*) break ;;
		esac
	done < /proc/stat
	[ -n "$k" ] && o+="K$k$nl"
	if ((sendI)); then
		o+="I $host $kern $ncpu ${BASH_VERSION%%(*}$nl$gi"
		sendI=0
	fi
	local mt=0 ma=0 st=0 sf=0 mb=0 mc=0 key v
	while read -r key v _; do
		case $key in
		MemTotal:) mt=$v ;; MemAvailable:) ma=$v ;; Buffers:) mb=$v ;; Cached:) mc=$v ;; SwapTotal:) st=$v ;; SwapFree:) sf=$v; break ;;
		esac
	done < /proc/meminfo
	o+="M $mt $ma $st $sf $mb $mc$nl"
	local l1 l5 l15 tasks up
	read -r l1 l5 l15 tasks _ < /proc/loadavg
	read -r up _ < /proc/uptime
	o+="L $l1 $l5 $l15 $tasks${nl}U $up$nl"
	while read -r line; do
		case $line in
		*:*)
			ifc=${line%%:*} ifc=${ifc// /}
			case $ifc in lo | veth* | docker* | br-* | virbr* | cni* | flannel* | cali* | tun* | tap* | tailscale*) continue ;; esac
			set -- ${line#*:}
			o+="NET $ifc $1 $9$nl"
			;;
		esac
	done < /proc/net/dev
	if ((n % 15 == 0 || (drill && (n - dn) % 5 == 0))); then
		local size used mnt
		{
			read -r _
			while read -r _ size used _ _ mnt; do
				case $mnt in /snap/* | /boot/efi | /var/lib/docker/*) continue ;; esac
				mnt=${mnt//[^[:print:]]/?} mnt=${mnt// /\\040}
				o+="D $mnt $size $used$nl"
			done
		} < <($T3 df -lkP -x tmpfs -x devtmpfs -x squashfs -x overlay -x efivarfs)
	fi
	if [ -n "$nv_pid" ]; then
		if kill -0 "$nv_pid" 2>/dev/null; then
			local g
			while IFS= read -t 0.05 -r -u "$nv_fd" g; do
				g=${g// /}
				gpu[${g%%,*}]=$g gat[${g%%,*}]=$SECONDS
			done
			for i in "${!gpu[@]}"; do o+="G ${gpu[i]} $((SECONDS - gat[i]))$nl"; done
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
