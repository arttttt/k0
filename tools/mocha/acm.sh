# Sourced only by the temporary USB diagnostic initramfs.
# The built-in serial gadget may already own the controller.
k0_bind_acm() (
    case "$serial" in
        ''|*[!0-9a-zA-Z_-]*) exit 1 ;;
    esac
    set -- /sys/class/udc/*
    [ "$#" = 1 ] && [ -d "$1" ] || exit 1
    controller=${1##*/}
    root=/sys/kernel/config
    if [ ! -d "$root/usb_gadget" ]; then
        "$bb" mount -t configfs none "$root" || exit 1
    fi
    cd "$root/usb_gadget" || exit 1
    "$bb" mkdir -p k0 || exit 1
    cd k0 || exit 1
    if [ ! -d functions/acm.usb0 ]; then
        # The same CDC-ACM identity as Linux g_serial.
        echo 0x0525 > idVendor || exit 1
        echo 0xa4a7 > idProduct || exit 1
        echo 0x02 > bDeviceClass || exit 1
        "$bb" mkdir -p strings/0x409 configs/c.1/strings/0x409 || exit 1
        echo "$serial" > strings/0x409/serialnumber || exit 1
        echo k0 > strings/0x409/manufacturer || exit 1
        echo 'k0 diagnostic serial' > strings/0x409/product || exit 1
        echo 'CDC ACM' > configs/c.1/strings/0x409/configuration || exit 1
        "$bb" mkdir functions/acm.usb0 || exit 1
    fi
    [ -L configs/c.1/acm.usb0 ] || "$bb" ln -s functions/acm.usb0 configs/c.1/ || exit 1
    [ -n "$("$bb" cat UDC)" ] || echo "$controller" > UDC
)

if [ ! -c /dev/ttyGS0 ]; then
    tries=0
    until k0_bind_acm; do
        tries=$((tries + 1))
        if [ "$tries" -ge 10 ]; then
            report "ACM setup failed"
            break
        fi
        "$bb" sleep 1
    done
fi
