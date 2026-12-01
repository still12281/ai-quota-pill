use std::collections::HashSet;
use std::path::PathBuf;
use windows::core::PWSTR;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RunningAiProcesses {
    pub codex: bool,
    pub antigravity: bool,
    pub claude: bool,
}

#[derive(Debug, Clone, Default)]
pub struct AiExePaths {
    pub codex: Option<PathBuf>,
    pub antigravity: Option<PathBuf>,
    pub claude: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct ProcessSnapshot {
    pub ai: RunningAiProcesses,
    pub exe_paths: AiExePaths,
    pub pids: HashSet<u32>,
}

fn query_process_path(pid: u32) -> Option<PathBuf> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if ok && len > 0 {
            Some(PathBuf::from(String::from_utf16_lossy(
                &buf[..len as usize],
            )))
        } else {
            None
        }
    }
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
                let pid = entry.th32ProcessID;
                result.pids.insert(pid);
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]).to_ascii_lowercase();

                match name.as_str() {
                    "chatgpt.exe" => {
                        result.ai.codex = true;
                        // Prefer ChatGPT.exe (OpenAI.Codex app) path for official logo assets
                        if result.exe_paths.codex.is_none() {
                            result.exe_paths.codex = query_process_path(pid);
                        }
                    }
                    "codex.exe" => {
                        result.ai.codex = true;
                        if result.exe_paths.codex.is_none() {
                            result.exe_paths.codex = query_process_path(pid);
                        }
                    }
                    "antigravity.exe" => {
                        result.ai.antigravity = true;
                        if result.exe_paths.antigravity.is_none() {
                            result.exe_paths.antigravity = query_process_path(pid);
                        }
                    }
                    "agy.exe" => {
                        result.ai.antigravity = true;
                        if result.exe_paths.antigravity.is_none() {
                            result.exe_paths.antigravity = query_process_path(pid);
                        }
                    }
                    "claude.exe" => {
                        result.ai.claude = true;
                        if result.exe_paths.claude.is_none() {
                            result.exe_paths.claude = query_process_path(pid);
                        }
                    }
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
