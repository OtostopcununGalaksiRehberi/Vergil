# -*- mode: python ; coding: utf-8 -*-
"""PyInstaller build specification for standalone single-file `vergil.exe`."""

import os
from PyInstaller.utils.hooks import collect_data_files, collect_submodules

spec_dir = SPECPATH  # Directory containing this .spec file (server/)
entry_script = os.path.join(spec_dir, "vergil_server", "cli.py")

hidden_imports = sorted(
    set(
        [
            "uvicorn",
            "uvicorn.logging",
            "uvicorn.loops",
            "uvicorn.loops.auto",
            "uvicorn.loops.asyncio",
            "uvicorn.protocols",
            "uvicorn.protocols.http",
            "uvicorn.protocols.http.auto",
            "uvicorn.protocols.http.h11_impl",
            "uvicorn.protocols.http.httptools_impl",
            "uvicorn.protocols.websockets",
            "uvicorn.protocols.websockets.auto",
            "uvicorn.lifespan",
            "uvicorn.lifespan.on",
            "uvicorn.lifespan.off",
            "h11",
            "anyio",
            "anyio._backends",
            "anyio._backends._asyncio",
            "starlette",
            "fastapi",
            "pydantic",
            "pydantic_core",
            "yaml",
            "psutil",
            "qrcode",
            "qrcode.image.svg",
            "httpx",
            "httpcore",
            "certifi",
            "idna",
            "sniffio",
            "vergil_server",
            "vergil_server.app",
            "vergil_server.auth",
            "vergil_server.cli",
            "vergil_server.config",
            "vergil_server.collectors",
            "vergil_server.collectors.projects",
            "vergil_server.collectors.quotas",
            "vergil_server.collectors.stats",
        ]
        + collect_submodules("uvicorn")
        + collect_submodules("vergil_server")
        + collect_submodules("qrcode.image")
    )
)

datas = []
datas += collect_data_files("certifi")

a = Analysis(
    [entry_script],
    pathex=[spec_dir],
    binaries=[],
    datas=datas,
    hiddenimports=hidden_imports,
    hookspath=[],
    hooksconfig={},
    runtime_hooks=[],
    excludes=["tkinter", "unittest", "pytest"],
    noarchive=False,
    optimize=0,
)
pyz = PYZ(a.pure)

exe = EXE(
    pyz,
    a.scripts,
    a.binaries,
    a.datas,
    [],
    name="vergil",
    debug=False,
    bootloader_ignore_signals=False,
    strip=False,
    upx=True,
    upx_exclude=[],
    runtime_tmpdir=None,
    console=True,
    disable_windowed_traceback=False,
    argv_emulation=False,
    target_arch=None,
    codesign_identity=None,
    entitlements_file=None,
)
