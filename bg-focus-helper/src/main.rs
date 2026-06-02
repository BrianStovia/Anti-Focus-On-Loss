#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use eframe::egui;
use windows::core::{PCSTR, PWSTR, w};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, CloseHandle};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_NAME_FORMAT,
    PROCESS_CREATE_THREAD, PROCESS_QUERY_INFORMATION, PROCESS_VM_OPERATION, PROCESS_VM_WRITE, PROCESS_VM_READ,
    CreateRemoteThread,
};
use windows::Win32::System::Memory::{VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RESERVE, MEM_RELEASE, PAGE_READWRITE};
use windows::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, WNDENUMPROC,
};

#[derive(Clone, Debug, PartialEq)]
struct GameProcess {
    pid: u32,
    hwnd: HWND,
    name: String,
    title: String,
}

struct EnumWindowsContext {
    processes: Vec<GameProcess>,
    current_pid: u32,
}

unsafe extern "system" fn scan_windows_callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let context = &mut *(lparam.0 as *mut EnumWindowsContext);
    
    // Only capture visible windows
    if !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }

    // Get window title
    let mut title_buf = [0u16; 512];
    let len = GetWindowTextW(hwnd, &mut title_buf);
    if len == 0 {
        return BOOL(1);
    }
    let title = String::from_utf16_lossy(&title_buf[..len as usize]);

    // Get process ID
    let mut pid = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == 0 || pid == context.current_pid {
        // Skip invalid processes or our own app
        return BOOL(1);
    }

    // Check if we already have this PID to avoid duplicate window entries
    if context.processes.iter().any(|p| p.pid == pid) {
        return BOOL(1);
    }

    // Get process name
    let name = get_process_name(pid).unwrap_or_else(|| "Unknown".to_string());

    context.processes.push(GameProcess {
        pid,
        hwnd,
        name,
        title,
    });

    BOOL(1)
}

fn get_process_name(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, BOOL(0), pid).ok()?;
        let mut path_buf = [0u16; 1024];
        let mut size = path_buf.len() as u32;
        let success = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR(path_buf.as_mut_ptr()),
            &mut size,
        );
        let _ = CloseHandle(handle);
        if success.is_ok() {
            let full_path = String::from_utf16_lossy(&path_buf[..size as usize]);
            if let Some(filename) = Path::new(&full_path).file_name() {
                return Some(filename.to_string_lossy().into_owned());
            }
        }
    }
    None
}

fn scan_game_processes() -> Vec<GameProcess> {
    let current_pid = unsafe { windows::Win32::System::Threading::GetCurrentProcessId() };
    let mut context = EnumWindowsContext {
        processes: Vec::new(),
        current_pid,
    };
    unsafe {
        let callback: WNDENUMPROC = Some(scan_windows_callback);
        let _ = EnumWindows(callback, LPARAM(&mut context as *mut EnumWindowsContext as isize));
    }
    // Sort alphabetically by process name
    context.processes.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    context.processes
}

fn find_dll_path() -> Option<PathBuf> {
    // Get current executable path
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(parent) = exe_path.parent() {
            // 1. Try same directory as executable
            let dll = parent.join("bg_focus_hook.dll");
            if dll.exists() {
                return Some(dll);
            }
            
            // 2. Try target directory variants (e.g. running from root with cargo run)
            let workspace_debug = parent.join("..").join("target").join("debug").join("bg_focus_hook.dll");
            if workspace_debug.exists() {
                return Some(workspace_debug);
            }
            let workspace_release = parent.join("..").join("target").join("release").join("bg_focus_hook.dll");
            if workspace_release.exists() {
                return Some(workspace_release);
            }
        }
    }
    
    // Fallback: check current directory and build locations
    let paths = vec![
        PathBuf::from("bg_focus_hook.dll"),
        PathBuf::from("target/debug/bg_focus_hook.dll"),
        PathBuf::from("target/release/bg_focus_hook.dll"),
        PathBuf::from("../target/debug/bg_focus_hook.dll"),
        PathBuf::from("../target/release/bg_focus_hook.dll"),
    ];
    for p in paths {
        if p.exists() {
            if let Ok(abs) = std::fs::canonicalize(&p) {
                return Some(abs);
            }
        }
    }
    None
}

fn inject_dll(pid: u32, dll_path: &Path) -> Result<(), String> {
    unsafe {
        let dll_path_str = dll_path.to_str().ok_or("Path contains invalid UTF-8 characters.")?;
        let mut dll_path_wide: Vec<u16> = dll_path_str.encode_utf16().collect();
        dll_path_wide.push(0);
        let dll_path_bytes_len = dll_path_wide.len() * 2;

        // Open target process
        let process_handle = OpenProcess(
            PROCESS_CREATE_THREAD | PROCESS_QUERY_INFORMATION | PROCESS_VM_OPERATION | PROCESS_VM_WRITE | PROCESS_VM_READ,
            BOOL(0),
            pid,
        ).map_err(|e| format!("Failed to open target process. Error: {}", e))?;

        // Allocate memory in target process
        let remote_memory = VirtualAllocEx(
            process_handle,
            None,
            dll_path_bytes_len,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        );
        if remote_memory.is_null() {
            let _ = CloseHandle(process_handle);
            return Err("Failed to allocate virtual memory in target process.".to_string());
        }

        // Write DLL path
        let mut bytes_written = 0;
        let success = WriteProcessMemory(
            process_handle,
            remote_memory,
            dll_path_wide.as_ptr() as *const std::ffi::c_void,
            dll_path_bytes_len,
            Some(&mut bytes_written),
        );
        if success.is_err() || bytes_written != dll_path_bytes_len {
            let _ = VirtualFreeEx(process_handle, remote_memory, 0, MEM_RELEASE);
            let _ = CloseHandle(process_handle);
            return Err("Failed to write DLL path into target process memory.".to_string());
        }

        // Get LoadLibraryW address
        let kernel32 = GetModuleHandleW(w!("kernel32.dll"))
            .map_err(|e| format!("Failed to locate kernel32.dll. Error: {}", e))?;
        let load_library_addr = GetProcAddress(kernel32, PCSTR(b"LoadLibraryW\0".as_ptr()))
            .ok_or("Failed to locate LoadLibraryW.")?;

        // Create remote thread
        let thread_handle = CreateRemoteThread(
            process_handle,
            None,
            0,
            Some(std::mem::transmute(load_library_addr)),
            Some(remote_memory),
            0,
            None,
        ).map_err(|e| format!("Failed to spawn remote thread. Error: {}", e))?;

        // Wait for LoadLibraryW to complete
        windows::Win32::System::Threading::WaitForSingleObject(thread_handle, 3000);

        // Free remote memory and close handles
        let _ = VirtualFreeEx(process_handle, remote_memory, 0, MEM_RELEASE);
        let _ = CloseHandle(thread_handle);
        let _ = CloseHandle(process_handle);

        Ok(())
    }
}

struct AntiPauseApp {
    search_query: String,
    processes: Vec<GameProcess>,
    selected_pid: Option<u32>,
    bypassed_pids: HashSet<u32>,
    status_message: String,
    status_is_error: bool,
    dll_path: Option<PathBuf>,
}

impl Default for AntiPauseApp {
    fn default() -> Self {
        let dll_path = find_dll_path();
        let processes = scan_game_processes();
        Self {
            search_query: String::new(),
            processes,
            selected_pid: None,
            bypassed_pids: HashSet::new(),
            status_message: "Ready. Select a process to apply focus bypass.".to_string(),
            status_is_error: false,
            dll_path,
        }
    }
}

impl eframe::App for AntiPauseApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Redraw every 5 seconds to keep the process list fresh
        ctx.request_repaint_after(std::time::Duration::from_secs(5));

        // Custom premium dark theme styling
        let mut visuals = egui::Visuals::dark();
        visuals.widgets.noninteractive.bg_fill = egui::Color32::from_rgb(26, 26, 36);
        visuals.widgets.inactive.bg_fill = egui::Color32::from_rgb(38, 38, 54);
        visuals.widgets.hovered.bg_fill = egui::Color32::from_rgb(52, 52, 74);
        visuals.widgets.active.bg_fill = egui::Color32::from_rgb(64, 64, 96);
        visuals.selection.bg_fill = egui::Color32::from_rgb(110, 68, 255); // Futuristic violet highlights
        ctx.set_visuals(visuals);

        egui::CentralPanel::default().show(ctx, |ui| {
            // Header
            ui.vertical_centered(|ui| {
                ui.add_space(8.0);
                ui.heading(
                    egui::RichText::new("🎮 Anti Pause On Loss")
                        .strong()
                        .size(20.0)
                        .color(egui::Color32::from_rgb(150, 110, 255)),
                );
                ui.label(
                    egui::RichText::new("Keep games active and audio playing when you alt-tab.")
                        .size(11.0)
                        .color(egui::Color32::from_rgb(160, 160, 180)),
                );
                ui.add_space(8.0);
            });

            // Warning Banner
            ui.group(|ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("⚠️ WARNING:").strong().color(egui::Color32::from_rgb(255, 170, 0)));
                    ui.label(
                        egui::RichText::new("Avoid using on multiplayer games to prevent anti-cheat bans.")
                            .small()
                            .color(egui::Color32::from_rgb(220, 220, 220)),
                    );
                });
            });

            ui.add_space(8.0);

            // DLL Path Status
            ui.horizontal(|ui| {
                ui.label("Hook DLL Status:");
                if let Some(ref path) = self.dll_path {
                    ui.label(egui::RichText::new("✓ Found").strong().color(egui::Color32::from_rgb(0, 230, 100)));
                    ui.small(format!("({})", path.file_name().unwrap_or_default().to_string_lossy()))
                        .on_hover_text(path.to_string_lossy());
                } else {
                    ui.label(egui::RichText::new("✗ Not Found").strong().color(egui::Color32::from_rgb(255, 60, 60)));
                    ui.label(
                        egui::RichText::new("(Build project first: cargo build)")
                            .small()
                            .color(egui::Color32::from_rgb(200, 100, 100)),
                    );
                }
            });

            ui.add_space(8.0);

            // Search Bar & Refresh
            ui.horizontal(|ui| {
                ui.label("🔍");
                ui.add(
                    egui::TextEdit::singleline(&mut self.search_query)
                        .hint_text("Search active window or process name...")
                        .desired_width(260.0),
                );

                if ui.button("🔄 Refresh").clicked() {
                    self.processes = scan_game_processes();
                    self.dll_path = find_dll_path();
                    self.status_message = format!("Found {} active windows.", self.processes.len());
                    self.status_is_error = false;
                }
            });

            ui.add_space(6.0);

            // Process List Section
            ui.group(|ui| {
                ui.set_min_height(200.0);
                ui.set_max_height(250.0);
                
                let filtered_processes: Vec<&GameProcess> = self.processes
                    .iter()
                    .filter(|p| {
                        self.search_query.is_empty()
                            || p.name.to_lowercase().contains(&self.search_query.to_lowercase())
                            || p.title.to_lowercase().contains(&self.search_query.to_lowercase())
                    })
                    .collect();

                if filtered_processes.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(50.0);
                        ui.label("No active windows found matching the search.");
                        ui.small("Make sure your game is running in windowed/borderless mode.");
                    });
                } else {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        for p in filtered_processes {
                            let is_selected = self.selected_pid == Some(p.pid);
                            let is_bypassed = self.bypassed_pids.contains(&p.pid);
                            
                            let mut item_text = format!("{} (PID: {})", p.name, p.pid);
                            if is_bypassed {
                                item_text += " [Active]";
                            }

                            ui.horizontal(|ui| {
                                let mut selectable = egui::RichText::new(&item_text).strong();
                                if is_bypassed {
                                    selectable = selectable.color(egui::Color32::from_rgb(0, 230, 100));
                                } else if is_selected {
                                    selectable = selectable.color(egui::Color32::from_rgb(180, 150, 255));
                                }

                                let response = ui.selectable_label(is_selected, selectable);
                                if response.clicked() {
                                    self.selected_pid = Some(p.pid);
                                }

                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.small(
                                        egui::RichText::new(&p.title)
                                            .italics()
                                            .color(egui::Color32::from_rgb(130, 130, 150)),
                                    );
                                });
                            });
                        }
                    });
                }
            });

            ui.add_space(10.0);

            // Action Buttons
            ui.horizontal(|ui| {
                let has_selection = self.selected_pid.is_some();
                let has_dll = self.dll_path.is_some();
                let enabled = has_selection && has_dll;

                let apply_btn = ui.add_enabled(
                    enabled,
                    egui::Button::new(
                        egui::RichText::new("🚀 Enable Focus Bypass")
                            .strong()
                            .color(if enabled { egui::Color32::WHITE } else { egui::Color32::from_rgb(120, 120, 120) }),
                    )
                    .fill(if enabled { egui::Color32::from_rgb(110, 68, 255) } else { egui::Color32::from_rgb(45, 45, 60) })
                    .min_size(egui::vec2(160.0, 32.0)),
                );

                if apply_btn.clicked() {
                    if let (Some(pid), Some(ref dll_path)) = (self.selected_pid, &self.dll_path) {
                        match inject_dll(pid, dll_path) {
                            Ok(_) => {
                                self.bypassed_pids.insert(pid);
                                self.status_message = format!("✓ Focus Bypass injected successfully into PID {}!", pid);
                                self.status_is_error = false;
                            }
                            Err(e) => {
                                self.status_message = format!("✗ Injection failed: {}", e);
                                self.status_is_error = true;
                            }
                        }
                    }
                }

                if ui.button("🗑 Clear Status").clicked() {
                    self.status_message = "Ready. Select a process to apply focus bypass.".to_string();
                    self.status_is_error = false;
                }
            });

            ui.add_space(6.0);

            // Status Bar
            ui.group(|ui| {
                ui.horizontal(|ui| {
                    let color = if self.status_is_error {
                        egui::Color32::from_rgb(255, 80, 80)
                    } else if self.status_message.starts_with("✓") {
                        egui::Color32::from_rgb(0, 230, 100)
                    } else {
                        egui::Color32::from_rgb(200, 200, 220)
                    };
                    ui.label(egui::RichText::new(&self.status_message).color(color));
                });
            });
        });
    }
}

fn main() -> Result<(), eframe::Error> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Anti Pause On Loss")
            .with_inner_size([460.0, 480.0])
            .with_resizable(false)
            .with_maximize_button(false),
        ..Default::default()
    };
    eframe::run_native(
        "anti_pause_on_loss",
        options,
        Box::new(|_cc| Ok(Box::new(AntiPauseApp::default()))),
    )
}
