pub mod sharp;

pub trait Dcs {
    type Error;

    /// A short command, sent to every link required by this panel.
    fn write(&mut self, opcode: u8, parameter: Option<u8>) -> Result<(), Self::Error>;
}
