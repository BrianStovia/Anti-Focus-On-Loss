# 🎮 Anti Pause On Loss

A premium, high-performance Windows utility written entirely in **Rust** that prevents single-player games from pausing, muting, or grabbing/snapping the mouse cursor when they lose focus (e.g., when Alt-Tabbing or clicking onto a secondary monitor in multi-monitor setups).

It features a futuristic, dark-themed native GUI built with `egui` and `eframe` that lets you scan and enable background focus with a single click.

---

## 🛠 How It Works

The project is split into two components:

1. **`bg-focus-hook` (DLL Injector Payload)**:
   - Written in Rust and compiled as a `.dll` library.
   - Detours Windows API functions using **MinHook**:
     - `GetForegroundWindow`: Returns the game's window handle so the game always believes it is active.
     - `SetCursorPos`: Disables cursor-snapping when the game is in the background, freeing your mouse to move across other screens.
     - `IsIconic`: Fakes the window state to report that it is not minimized even when Alt-Tabbed.
   - Subclasses the game's **WndProc** (Window Procedure) to intercept and suppress focus deactivation messages:
     - `WM_ACTIVATE` / `WM_ACTIVATEAPP`: Fakes an active state when deactivation occurs.
     - `WM_NCACTIVATE`: Retains the active title bar aesthetics.
     - `WM_KILLFOCUS`: Discards keyboard focus loss signals.

2. **`anti-pause-on-loss` (Native GUI Injector)**:
   - Built with the lightweight, super-fast `egui`/`eframe` Rust GUI toolkit.
   - Scans and lists only running processes with visible windows (filtering out system background clutter).
   - Permits searching and filtering in real-time.
   - Performs standard, memory-safe DLL injection into the target process utilizing `CreateRemoteThread`.

---

## ⚠️ Anti-Cheat Warning (Crucial)

> [!WARNING]
> **ONLINE GAMES WARNING**: 
> Because this utility uses DLL injection and API hooking (techniques also used by game cheats), it is strictly intended for **offline, single-player games**.
> **NEVER** use this utility on multiplayer games with active anti-cheat systems (such as Easy Anti-Cheat, BattlEye, Ricochet, Vanguard, etc.) as it will likely result in an automatic and permanent account ban.

---

## 🚀 How to Build and Run

### 📋 Prerequisites
Ensure you have the Rust compiler toolchain installed on your Windows system:
- [Rust Toolchain installation guide](https://www.rust-lang.org/tools/install)

### 1️⃣ Compile the Project
Open a terminal (Command Prompt or PowerShell) in the project root directory and compile both crates in release mode:

```bash
cargo build --release
```

> [!TIP]
> On Windows, if you encounter `OS Error 32 (The process cannot access the file...)` during compilation, it is due to Windows Defender or a file indexer locking intermediate build files. You can safely compile using a single thread to bypass this issue:
> ```bash
> cargo build --release -j 1
> ```

### 2️⃣ Run the App
Once compiled, navigate to the target directory:
- Executable GUI: `target/release/anti-pause-on-loss.exe`
- Payload Hook: `target/release/bg_focus_hook.dll` (The helper app automatically detects this file in the same directory or target tree).

Launch the helper GUI, select your target game window from the list, and click **🚀 Enable Focus Bypass**.

---

## 🎨 Technology Stack
- **Backend/Logic**: Pure Rust (`windows` crate)
- **GUI Framework**: `egui` & `eframe` (Immediate-mode native GUI)
- **API Hooking Engine**: `minhook` crate (Safe Rust bindings for MinHook)
- **Target OS**: Windows (64-bit)

---

## 📝 License
This project is provided for educational and gaming enhancement purposes. Use at your own risk.
