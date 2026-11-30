mod protocol;
mod windows;

use std::io;

fn main() -> io::Result<()> {
    windows::clear_stdio_inheritance();
    protocol::run(io::BufReader::new(io::stdin()), io::stdout().lock())
}
