//! Canonical length-checked binary encoding for Monero escrow records, messages, and letters.
//!
//! Integers are little-endian. Variable-length fields carry a `u32` length.
//! Every decoded Ed25519 point is checked for canonical encoding and prime-order subgroup
//! membership (`is_torsion_free`); every decoded scalar is checked for canonical reduction mod `l`.

use curve25519_dalek::edwards::EdwardsPoint;
use curve25519_dalek::scalar::Scalar;
use openbazaar_xmr::{address_for, MoneroAddress, XmrNetwork};

use crate::crypto::{point_from_bytes, point_to_bytes, scalar_from_bytes};
use crate::Error;

pub const MEMO_MAX: usize = 4_096;
pub const ADDRESS_MAX: usize = 128;
const VAR_MAX: usize = 1 << 20;

pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn new(magic: &[u8; 4], version: u8) -> Self {
        let mut buf = Vec::with_capacity(256);
        buf.extend_from_slice(magic);
        buf.push(version);
        Self { buf }
    }

    pub fn u8(&mut self, value: u8) {
        self.buf.push(value);
    }

    pub fn u32(&mut self, value: u32) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn u64(&mut self, value: u64) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn bytes(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    pub fn var(&mut self, bytes: &[u8]) {
        self.u32(bytes.len() as u32);
        self.bytes(bytes);
    }

    pub fn point(&mut self, point: &EdwardsPoint) {
        self.bytes(&point_to_bytes(point));
    }

    pub fn scalar(&mut self, scalar: &Scalar) {
        self.bytes(&scalar.to_bytes());
    }

    pub fn address(&mut self, address: &MoneroAddress) {
        let text = address.to_string();
        self.var(text.as_bytes());
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.buf
    }

    pub fn finish(self) -> Vec<u8> {
        self.buf
    }
}

pub struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8], magic: &[u8; 4], version: u8) -> Result<Self, Error> {
        let mut reader = Self { bytes, at: 0 };
        if &reader.array::<4>()? != magic {
            return Err(Error::Malformed);
        }
        if reader.u8()? != version {
            return Err(Error::Malformed);
        }
        Ok(reader)
    }

    pub fn position(&self) -> usize {
        self.at
    }

    pub fn take(&mut self, len: usize) -> Result<&'a [u8], Error> {
        let end = self.at.checked_add(len).ok_or(Error::Malformed)?;
        if end > self.bytes.len() {
            return Err(Error::Malformed);
        }
        let slice = &self.bytes[self.at..end];
        self.at = end;
        Ok(slice)
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    pub fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.array::<1>()?[0])
    }

    pub fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    pub fn u64(&mut self) -> Result<u64, Error> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    pub fn var(&mut self, max: usize) -> Result<&'a [u8], Error> {
        let len = self.u32()? as usize;
        if len > max.min(VAR_MAX) {
            return Err(Error::Malformed);
        }
        self.take(len)
    }

    /// Decode a canonical, torsion-free, non-identity Ed25519 point.
    pub fn point(&mut self) -> Result<EdwardsPoint, Error> {
        point_from_bytes(&self.array()?)
    }

    /// Decode a canonical Ed25519 scalar (`< l`).
    pub fn scalar(&mut self) -> Result<Scalar, Error> {
        scalar_from_bytes(&self.array()?)
    }

    pub fn address(&mut self, network: XmrNetwork) -> Result<MoneroAddress, Error> {
        let raw = self.var(ADDRESS_MAX)?;
        let text = core::str::from_utf8(raw).map_err(|_| Error::Malformed)?;
        address_for(text, network).map_err(|_| Error::Malformed)
    }

    pub fn finish(self) -> Result<(), Error> {
        if self.at == self.bytes.len() {
            Ok(())
        } else {
            Err(Error::Malformed)
        }
    }
}
