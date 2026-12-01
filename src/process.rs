use std::collections::HashSet;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RunningAiProcesses {
    pub codex: bool,
    pub antigravity: bool,
    pub claude: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ProcessSnapshot {
    pub ai: RunningAiProcesses,
    pub pids: HashSet<u32>,
}

pub fn scan_processes() -> ProcessSnapshot {
    let mut result = ProcessSnapshot::default();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return result;
        };

        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };

        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                result.pids.insert(entry.th32ProcessID);
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]).to_ascii_lowercase();

                match name.as_str() {
                    "codex.exe" | "chatgpt.exe" => result.ai.codex = true,
                    "antigravity.exe" | "agy.exe" => result.ai.antigravity = true,
                    "claude.exe" => result.ai.claude = true,
                    _ => {}
                }

                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }

        let _ = CloseHandle(snapshot);
    }
    result
}
