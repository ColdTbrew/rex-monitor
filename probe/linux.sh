lease=${1:-6}
stty -echo 2>/dev/null
nv_fd=
if command -v nvidia-smi >/dev/null 2>&1; then
	coproc NVS { exec nvidia-smi --query-gpu=index,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw --format=csv,noheader,nounits -lms 2000 2>/dev/null; }
	nv_fd=${NVS[0]}
	trap 'kill "$NVS_PID" 2>/dev/null' EXIT
fi
read -r host < /proc/sys/kernel/hostname
read -r kern < /proc/sys/kernel/osrelease
gpu=()
n=0
nl=$'\n'
while IFS= read -t "$lease" -r req; do
	n=$((n + 1))
	o=$'\e[H\e[2J\e[3J'"N $n $req$nl"
	ncpu=0 cores=
	while read -r k rest; do
		case $k in
		cpu) o+="C $rest$nl" ;;
		cpu*) ncpu=$((ncpu + 1)); [ "$req" = d ] && cores+="K ${k#cpu} $rest$nl" ;;
		*) break ;;
		esac
	done < /proc/stat
	o+="I $host $kern $ncpu$nl$cores"
	mt=0 ma=0 st=0 sf=0 mb=0 mc=0
	while read -r k v _; do
		case $k in
		MemTotal:) mt=$v ;; MemAvailable:) ma=$v ;; Buffers:) mb=$v ;; Cached:) mc=$v ;; SwapTotal:) st=$v ;; SwapFree:) sf=$v; break ;;
		esac
	done < /proc/meminfo
	o+="M $mt $ma $st $sf $mb $mc$nl"
	read -r l1 l5 l15 tasks _ < /proc/loadavg
	read -r up _ < /proc/uptime
	o+="L $l1 $l5 $l15 $tasks${nl}U $up$nl"
	rx=0 tx=0
	while read -r line; do
		case $line in
		*:*)
			ifc=${line%%:*}
			case $ifc in lo | veth* | docker* | br-* | virbr* | cni* | flannel* | cali* | tun* | tap*) continue ;; esac
			set -- ${line#*:}
			rx=$((rx + $1)) tx=$((tx + $9))
			;;
		esac
	done < /proc/net/dev
	o+="NET $rx $tx$nl"
	if [ $((n % 15)) -eq 1 ] || [ "$req" = d ]; then
		while read -r _ size used _ _ mnt; do
			case $mnt in /snap/* | /boot/efi | /var/lib/docker/*) continue ;; esac
			o+="D $mnt $size $used$nl"
		done < <(df -kP -x tmpfs -x devtmpfs -x squashfs -x overlay -x efivarfs 2>/dev/null | tail -n +2)
	fi
	if [ -n "$nv_fd" ]; then
		while IFS= read -t 0.01 -r -u "$nv_fd" g; do
			gpu[${g%%,*}]=$g
		done
		for g in "${gpu[@]}"; do o+="G $g$nl"; done
	fi
	if [ "$req" = d ]; then
		while read -r pid pc pm comm; do
			o+="P $pid $pc $pm $comm$nl"
		done < <(ps -eo pid=,pcpu=,pmem=,comm= --sort=-pcpu 2>/dev/null | head -n 12)
	fi
	printf '%sEND %s\n' "$o" "$n"
done
