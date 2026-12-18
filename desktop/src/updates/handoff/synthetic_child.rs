use std::io::{self, Read, Write};
use std::process::ExitCode;
use std::time::Duration;

#[cfg(windows)]
mod win {
    use core::ffi::c_void;

    pub type Handle = *mut c_void;

    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetStdHandle(nstdhandle: u32) -> Handle;
        pub fn CloseHandle(hobject: Handle) -> i32;
    }

    pub const STD_INPUT_HANDLE: u32 = -10i32 as u32;
}

fn read_line(input: &mut impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    loop {
        let mut byte = [0u8; 1];
        input.read_exact(&mut byte)?;
        line.push(byte[0]);
        if line.ends_with(b"\n") {
            return Ok(line);
        }
        if line.len() > limit {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
}

fn read_resume(input: &mut impl Read) -> io::Result<String> {
    if read_line(input, 16)? != b"UMSTART1\n" {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let line = read_line(input, 64)?;
    let version = line.strip_suffix(b"\n").ok_or(io::ErrorKind::InvalidData)?;
    String::from_utf8(version.to_vec()).map_err(|_| io::ErrorKind::InvalidData.into())
}

fn write_marker() {
    if let Some(marker) = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(|dir| dir.join("committed.flag")))
    {
        let _ = std::fs::write(marker, b"committed");
    }
}

fn main() -> ExitCode {
    let mode = std::env::args().nth(1).unwrap_or_default();
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let version = match read_resume(&mut input) {
        Ok(version) => version,
        Err(_) => return ExitCode::from(10),
    };

    if let Some(expected) = mode.strip_prefix("accept=") {
        if version != expected {
            return ExitCode::from(11);
        }
        if output
            .write_all(&[0x52])
            .and_then(|_| output.flush())
            .is_err()
        {
            return ExitCode::from(12);
        }
        let mut command = [0u8; 1];
        if input.read_exact(&mut command).is_err() || command[0] != 0x43 {
            return ExitCode::from(13);
        }
        write_marker();
        return ExitCode::from(0);
    }

    if let Some(expected) = mode.strip_prefix("expect=") {
        if version == expected {
            let _ = output.write_all(&[0x52]).and_then(|_| output.flush());
        }
        return ExitCode::from(14);
    }

    match mode.as_str() {
        "exit_before_ready" => ExitCode::from(15),
        "bad_ready" => {
            let _ = output.write_all(&[b'X']).and_then(|_| output.flush());
            ExitCode::from(16)
        }
        "close_input_after_ready" => {
            if output
                .write_all(&[0x52])
                .and_then(|_| output.flush())
                .is_err()
            {
                return ExitCode::from(17);
            }
            #[cfg(windows)]
            unsafe {
                win::CloseHandle(win::GetStdHandle(win::STD_INPUT_HANDLE));
            }
            std::thread::sleep(Duration::from_secs(5));
            ExitCode::from(0)
        }
        _ => ExitCode::from(18),
    }
}
