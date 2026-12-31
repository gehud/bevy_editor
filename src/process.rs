//! Runs a program in the background and collects its output line by line.

use std::{
    io::{self, BufRead, BufReader, Read},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Mutex,
        mpsc::{self, Receiver, Sender},
    },
    thread,
};

/// A running program. Dropping it ends the program.
pub(crate) struct Process {
    child: Child,
    output: Mutex<Receiver<String>>,
}

impl Process {
    pub fn start(command: &mut Command) -> io::Result<Self> {
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let (sender, output) = mpsc::channel();
        forward(child.stdout.take().unwrap(), sender.clone());
        forward(child.stderr.take().unwrap(), sender);
        Ok(Self {
            child,
            output: Mutex::new(output),
        })
    }

    /// The lines written since the last call, and the result once the program has ended.
    pub fn read(&mut self) -> (Vec<String>, Option<io::Result<ExitStatus>>) {
        let output = self.output.get_mut().unwrap();
        let mut lines = Vec::new();
        loop {
            match output.try_recv() {
                Ok(line) => lines.push(line),
                Err(mpsc::TryRecvError::Empty) => return (lines, None),
                Err(mpsc::TryRecvError::Disconnected) => {
                    return (lines, Some(self.child.wait()));
                }
            }
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn forward(stream: impl Read + Send + 'static, output: Sender<String>) {
    thread::spawn(move || {
        for line in BufReader::new(stream).split(b'\n').map_while(Result::ok) {
            let line = String::from_utf8_lossy(&line).trim_end().to_owned();
            if output.send(line).is_err() {
                break;
            }
        }
    });
}
