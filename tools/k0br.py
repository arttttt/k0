#!/usr/bin/env python3
"""Explain a binary k0 boot report without accessing the boot storage."""
import argparse
import locale
from pathlib import Path
import struct
import sys
from typing import NamedTuple


PROPERTY = Path("/sys/firmware/devicetree/base/chosen/k0,boot-result")
# Header, generation, actual and plan hashes, trial fields, requested hash, reserved.
V1 = struct.Struct(">4s4BQ32s32s4BI32s8s")
APP, LNX = 1, 2
EMBEDDED, WORKING, TRIAL = range(3)
ROLES = ("embedded", "working", "trial")
PROFILES = ("public", "dev")
REASONS = {
    0: ("Selected the requested kit.", "Выбран запрошенный комплект."),
    1: ("Local override selected working.", "Локальный маркер принудительно выбрал working."),
    2: ("Plan unavailable or invalid, or filesystem rejected.",
        "План недоступен или недействителен, либо файловая система отклонена."),
    3: ("Storage or controller session failed.", "Ошибка носителя или сеанса с контроллером."),
    4: ("Trial kit missing, corrupt or incompatible.",
        "Пробный комплект отсутствует, повреждён или несовместим."),
    5: ("Working kit missing, corrupt or incompatible.",
        "Рабочий комплект отсутствует, повреждён или несовместим."),
    6: ("Automatic trial accounting unavailable or invalid.",
        "Учёт пробной загрузки недоступен или состояние некорректно."),
    7: ("Attempt spent without confirmation. Reset cause unknown.",
        "Попытка израсходована без подтверждения. Причина перезапуска неизвестна."),
    8: ("Watchdog unavailable or failed to start.",
        "Сторожевой таймер недоступен или не запустился."),
    9: ("Trial state commit or readback failed.",
        "Ошибка сохранения или контрольного чтения состояния попытки."),
}


class Report(NamedTuple):
    source: int
    role: int
    reason: int
    generation: int
    actual_hash: bytes
    plan_hash: bytes
    attempt: int
    limit: int
    profile: int
    requested: int
    watchdog_ms: int
    requested_hash: bytes


def decode(data):
    if len(data) != V1.size:
        raise ValueError(f"expected exactly {V1.size} bytes")
    if not any(data):
        raise ValueError("no report (empty k0,boot-result)")
    magic, version, *fields, reserved = V1.unpack(data)
    if magic != b"K0BR":
        raise ValueError("invalid K0BR magic")
    if version != 1:
        raise ValueError(f"unsupported K0BR version {version}")
    if any(reserved):
        raise ValueError("nonzero reserved bytes")
    r = Report(*fields)
    if r.source not in (APP, LNX) or r.role >= len(ROLES) or r.requested >= len(ROLES):
        raise ValueError("unknown source or role")
    if r.profile >= len(PROFILES) or r.reason not in REASONS:
        raise ValueError("unknown profile or reason")
    if (r.source == LNX) != (r.role == EMBEDDED):
        raise ValueError("source and role disagree")
    if r.limit and r.requested != TRIAL:
        raise ValueError("attempt limit without a requested trial")
    # A transport failure ends the session. A state commit failure can
    # select either working or embedded, depending on media availability.
    if r.reason in (1, 4, 6, 7, 8, 9):
        allowed_roles = (WORKING, EMBEDDED) if r.reason == 9 else (WORKING,)
        if r.requested != TRIAL or r.role not in allowed_roles:
            raise ValueError("inconsistent trial fallback")
    elif r.reason and r.role != EMBEDDED:
        raise ValueError("failure requires embedded Linux")
    if r.requested == 0:
        if r.source != LNX or r.generation or r.limit or any(r.plan_hash + r.requested_hash):
            raise ValueError("inconsistent empty plan")
    elif not r.generation or not any(r.requested_hash):
        raise ValueError("missing plan generation or requested kit identity")
    if r.reason == 0 and (r.source != APP or r.role != r.requested or r.actual_hash != r.requested_hash):
        raise ValueError("selected kit does not match the request")
    if r.attempt:
        if r.reason or r.role != TRIAL or r.attempt > r.limit or not r.watchdog_ms:
            raise ValueError("inconsistent pending trial")
    elif r.watchdog_ms:
        raise ValueError("watchdog period without a pending attempt")
    return r


def explain(r, language):
    def tr(en, ru):
        return ru if language == "ru" else en

    source = "APP" if r.source == APP else "LNX"
    role = (tr("emergency Linux", "аварийный Linux"),
            tr("working kit", "рабочий комплект"),
            tr("trial kit", "пробный комплект"))[r.role]
    requested = ROLES[r.requested] if r.requested else tr("unknown", "неизвестно")
    lines = [
        f"K0BR v1 · {tr('Handoff', 'Передача управления')} → {source} / {ROLES[r.role]} ({role})",
        f"{tr('Reason', 'Причина')} [{r.reason}]  {tr(*REASONS[r.reason])}",
        f"{tr('Requested', 'Запрошено')}  {requested}    {tr('Profile', 'Профиль')}  {PROFILES[r.profile]}",
    ]
    if r.generation:
        lines.append(f"{tr('Plan generation', 'Поколение плана')}  {r.generation}")
    if r.attempt:
        lines.append(f"{tr('Attempt', 'Попытка')}  {r.attempt}/{r.limit} · "
                     + tr("confirmation pending at handoff", "при передаче требовалось подтверждение"))
        lines.append(f"Watchdog  {r.watchdog_ms} {tr('ms', 'мс')}")
    else:
        lines.append(tr("No pending ticket or watchdog at handoff.",
                        "При передаче нет активного билета и таймера пробной загрузки."))
        if r.limit:
            lines.append(f"{tr('Signed attempt limit', 'Лимит попыток по плану')}  {r.limit}")
    actual = "zImage" if r.source == LNX else "kit.bin"
    lines.extend(["", "SHA-256", f"  {actual}  {r.actual_hash.hex()}"])
    if r.generation:
        lines.append(f"  plan.bin {r.plan_hash.hex()}")
        if r.source == LNX or r.actual_hash != r.requested_hash:
            lines.append(f"  {tr('Requested', 'Запрошенный')} kit.bin  {r.requested_hash.hex()}")
    return "\n".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", nargs="?", default=str(PROPERTY),
                        help=f"binary file, or - for stdin (default: {PROPERTY})")
    language = locale.getlocale()[0] or ""
    parser.add_argument("--lang", choices=("en", "ru"), default="ru" if language.startswith("ru") else "en",
                        help="report language (default: system locale, fallback en)")
    args = parser.parse_args()
    try:
        # Read one extra byte to catch oversized inputs without loading a whole image.
        if args.report == "-":
            data = sys.stdin.buffer.read(V1.size + 1)
        else:
            with Path(args.report).open("rb") as stream:
                data = stream.read(V1.size + 1)
        print(explain(decode(data), args.lang))
    except (OSError, ValueError) as error:
        parser.exit(1, f"k0br: {error}\n")


if __name__ == "__main__":
    main()
