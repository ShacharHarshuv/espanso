/*
 * This file is part of espanso.
 *
 * Copyright (C) 2019-2021 Federico Terzi
 *
 * espanso is free software: you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation, either version 3 of the License, or
 * (at your option) any later version.
 *
 * espanso is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 * GNU General Public License for more details.
 *
 * You should have received a copy of the GNU General Public License
 * along with espanso.  If not, see <https://www.gnu.org/licenses/>.
 */

use anyhow::Result;
use std::{
    fs::{File, OpenOptions},
    path::{Path, PathBuf},
};
use std::{
    io::Write,
    sync::{Arc, Mutex},
};

/// How many logs of the previous executions are kept
const MAX_ARCHIVED_LOGS: usize = 5;

/// This struct can be passed as an output to the logger to "defer" the
/// decision of the output file
#[derive(Clone)]
pub(crate) struct FileProxy {
    output: Arc<Mutex<Output>>,
}

enum Output {
    Memory(Vec<u8>),
    File(File),
}

impl FileProxy {
    pub fn new() -> Self {
        Self {
            output: Arc::new(Mutex::new(Output::Memory(Vec::new()))),
        }
    }

    pub fn set_output_file(&self, path: &Path, read_only: bool, create_new: bool) -> Result<()> {
        // Archive the previous log, if present. It might be the only trace of a crash
        if create_new && !read_only && path.is_file() {
            rotate_logs(path)?;
        }

        let mut log_file = OpenOptions::new()
            .read(true)
            .write(!read_only)
            .create(true)
            .append(true)
            .open(path)?;
        let mut lock = self.output.lock().expect("unable to obtain FileProxy lock");

        // Transfer the log content that has been buffered into the file
        if let Output::Memory(buffered) = &mut (*lock) {
            log_file.write_all(buffered)?;
            buffered.clear();
        }
        *lock = Output::File(log_file);
        Ok(())
    }
}

/// Rename `espanso.log` to `espanso.1.log`, `espanso.1.log` to `espanso.2.log` and so on,
/// discarding the oldest one.
fn rotate_logs(path: &Path) -> std::io::Result<()> {
    for index in (1..MAX_ARCHIVED_LOGS).rev() {
        let source = archived_log_path(path, index);
        if source.is_file() {
            std::fs::rename(source, archived_log_path(path, index + 1))?;
        }
    }
    std::fs::rename(path, archived_log_path(path, 1))
}

fn archived_log_path(path: &Path, index: usize) -> PathBuf {
    path.with_extension(format!("{index}.log"))
}

impl Write for FileProxy {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self.output.lock() {
            Ok(mut lock) => {
                match &mut (*lock) {
                    // Write to the memory buffer until a file is ready
                    Output::Memory(buffer) => buffer.write(buf),
                    Output::File(output) => output.write(buf),
                }
            }
            Err(_) => Err(std::io::Error::other("lock poison error")),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self.output.lock() {
            Ok(mut lock) => match &mut (*lock) {
                Output::Memory(buffer) => buffer.flush(),
                Output::File(output) => output.flush(),
            },
            Err(_) => Err(std::io::Error::other("lock poison error")),
        }
    }
}

#[macro_export]
macro_rules! info_println {
  ($($tts:tt)*) => {
    println!($($tts)*);
    log::info!($($tts)*);
  }
}

#[macro_export]
macro_rules! warn_eprintln {
  ($($tts:tt)*) => {
    eprintln!($($tts)*);
    log::warn!($($tts)*);
  }
}

#[macro_export]
macro_rules! error_eprintln {
  ($($tts:tt)*) => {
    eprintln!($($tts)*);
    log::error!($($tts)*);
  }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempdir::TempDir;

    #[test]
    fn previous_logs_are_archived() {
        let dir = TempDir::new("espanso-logs").unwrap();
        let log = dir.path().join("espanso.log");

        for run in 0..=(MAX_ARCHIVED_LOGS + 1) {
            let mut proxy = FileProxy::new();
            proxy.set_output_file(&log, false, true).unwrap();
            write!(proxy, "run {run}").unwrap();
        }

        let read = |path: &Path| std::fs::read_to_string(path).unwrap();
        assert_eq!(read(&log), format!("run {}", MAX_ARCHIVED_LOGS + 1));
        assert_eq!(
            read(&dir.path().join("espanso.1.log")),
            format!("run {MAX_ARCHIVED_LOGS}")
        );
        assert_eq!(read(&archived_log_path(&log, MAX_ARCHIVED_LOGS)), "run 1");
        assert!(!archived_log_path(&log, MAX_ARCHIVED_LOGS + 1).exists());
    }
}
