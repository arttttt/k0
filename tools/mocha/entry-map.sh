# Read the tree Linux actually received, including release trees where
# k0,entry-map is absent. Only the original probe tree has that property.
chosen=/proc/device-tree/chosen
if [ -r "$chosen/k0,boot-result" ]; then
    result=$("$bb" hexdump -v -e '1/1 "%02x"' "$chosen/k0,boot-result")
    reply "data k0.result=$result"
fi
if [ -f /tunnel4.ko ]; then
    field module.tunnel4 /sys/module/tunnel4/initstate
fi
# Count the raw property, including any NUL. Keep the arguments private.
if [ -r "$chosen/bootargs" ]; then
    count=$("$bb" wc -c < "$chosen/bootargs") && reply "data dt.bootargs.bytes=$count"
fi
for prop in "$chosen"/k0,entry-map "$chosen"/linux,initrd-* \
        /proc/device-tree/memory*/reg /proc/device-tree/reserved-memory/*/reg; do
    [ -f "$prop" ] || continue
    value=$("$bb" hexdump -v -n 128 -e '1/1 "%02x"' "$prop")
    reply "data dt.${prop#/proc/device-tree/}=$value"
done
if [ -r /sys/firmware/fdt ]; then
    header=$("$bb" hexdump -v -n 128 -e '1/1 "%02x"' /sys/firmware/fdt)
    reply "data dt.header=$header"
fi
for arg in $("$bb" cat /proc/cmdline); do
    case "$arg" in
        mem=*|lp0_vec=*|tegra_fbmem=*|nvdumper*=*|tsec*=*|tzram*=*|ramoops*=*)
            reply "data linux.$arg" ;;
    esac
done
while read -r region colon label; do
    case "$label" in
        "System RAM"|"Kernel "*|reserved|ramoops*|framebuffer*)
            reply "data iomem.$region=$label" ;;
    esac
done </proc/iomem
for dev in /sys/block/mmcblk[0-9]; do
    read -r type < "$dev/device/type" || continue
    [ "$type" = MMC ] && field linux.csd "$dev/device/csd"
done
