pub mod sharp;

/// Sends MIPI Display Command Set (DCS) short writes over the panel's links.
pub trait DisplayCommandSetWriter {
    type Error;

    /// A short command, sent to every link required by this panel.
    fn write(&mut self, opcode: u8, parameter: Option<u8>) -> Result<(), Self::Error>;
}
