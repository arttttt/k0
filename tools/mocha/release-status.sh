# Included in the temporary ACM status reply for both release boot paths.
# Report early events even after they have left the short USB log window.
"$bb" dmesg |
    "$bb" grep -iE '\] (psci:|SMP:|Memory:|mmc0: new |sdhci-tegra .*Pad autocal|tegra-wdt |watchdog:|cfg80211: failed to load regulatory.db)' |
    "$bb" tail -n 32 |
    while IFS= read -r line; do reply "data early=$line"; done
for path in /sys/block/mmcblk[0-9]; do
    read -r type < "$path/device/type" || continue
    [ "$type" = MMC ] || continue
    field emmc.sectors "$path/size"
    field emmc.csd "$path/device/csd"
done
for path in /sys/class/power_supply/*; do
    [ -r "$path/capacity" ] && field battery.capacity "$path/capacity"
done
field sleep.states /sys/power/state
field sleep.modes /sys/power/mem_sleep
for key in compatible method; do
    value=$("$bb" cat "/proc/device-tree/psci/$key" 2>/dev/null) || continue
    reply "data psci.$key=$value"
done
if [ -c /dev/watchdog0 ]; then
    reply "data watchdog.node=present"
else
    reply "data watchdog.node=absent"
fi
