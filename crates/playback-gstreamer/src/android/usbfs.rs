//! The Linux USB device file Android hands Rufin, as the kernel's usbfs takes it
//! (include/uapi/linux/usbdevice_fs.h): control requests, interfaces taken from and given back
//! to their kernel drivers, and isochronous transfers.
#![allow(unsafe_code)] // ioctls on the device file.

use std::io;
use std::os::fd::{AsRawFd, OwnedFd};

const fn ioctl(direction: u32, number: u32, size: usize) -> libc::Ioctl {
    ((direction << 30) | ((size as u32) << 16) | ((b'U' as u32) << 8) | number) as libc::Ioctl
}
const NONE: u32 = 0;
const WRITE: u32 = 1;
const READ: u32 = 2;

#[repr(C)]
struct ControlTransfer {
    request_type: u8,
    request: u8,
    value: u16,
    index: u16,
    length: u16,
    timeout_ms: u32,
    data: *mut libc::c_void,
}

#[repr(C)]
struct SetInterface {
    interface: libc::c_uint,
    alternate: libc::c_uint,
}

#[repr(C)]
struct InterfaceIoctl {
    interface: libc::c_int,
    code: libc::c_int,
    data: *mut libc::c_void,
}

#[repr(C)]
struct DisconnectClaim {
    interface: libc::c_uint,
    flags: libc::c_uint,
    driver: [libc::c_char; 256],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct IsoPacket {
    pub(super) length: libc::c_uint,
    pub(super) actual_length: libc::c_uint,
    pub(super) status: libc::c_uint,
}

#[repr(C)]
struct UrbHeader {
    kind: u8,
    endpoint: u8,
    status: libc::c_int,
    flags: libc::c_uint,
    buffer: *mut libc::c_void,
    buffer_length: libc::c_int,
    actual_length: libc::c_int,
    start_frame: libc::c_int,
    packets: libc::c_int,
    error_count: libc::c_int,
    signal: libc::c_uint,
    context: *mut libc::c_void,
}

const CONTROL: libc::Ioctl = ioctl(READ | WRITE, 0, size_of::<ControlTransfer>());
const SET_INTERFACE: libc::Ioctl = ioctl(READ, 4, size_of::<SetInterface>());
const SET_CONFIGURATION: libc::Ioctl = ioctl(READ, 5, size_of::<libc::c_uint>());
const SUBMIT_URB: libc::Ioctl = ioctl(READ, 10, size_of::<UrbHeader>());
const DISCARD_URB: libc::Ioctl = ioctl(NONE, 11, 0);
const REAP_URB_NDELAY: libc::Ioctl = ioctl(WRITE, 13, size_of::<*mut libc::c_void>());
const RELEASE_INTERFACE: libc::Ioctl = ioctl(READ, 16, size_of::<libc::c_uint>());
const INTERFACE_IOCTL: libc::Ioctl = ioctl(READ | WRITE, 18, size_of::<InterfaceIoctl>());
const DISCONNECT_CLAIM: libc::Ioctl = ioctl(READ, 27, size_of::<DisconnectClaim>());
const GET_SPEED: libc::Ioctl = ioctl(NONE, 31, 0);
const DISCONNECT: libc::c_int = ioctl(NONE, 22, 0) as libc::c_int;
const CONNECT: libc::c_int = ioctl(NONE, 23, 0) as libc::c_int;
const URB_TYPE_ISO: u8 = 0;
const URB_ISO_ASAP: libc::c_uint = 0x02;

/// The packets an isochronous transfer carries at most.
pub(super) const URB_PACKETS: usize = 64;

/// An isochronous transfer and its data, at one address from submission to reaping.
#[repr(C)]
pub(super) struct IsoUrb {
    header: UrbHeader,
    packets: [IsoPacket; URB_PACKETS],
    data: Vec<u8>,
    /// Frames of audio it carries, for the output's delay.
    pub(super) frames: u32,
}

impl std::fmt::Debug for IsoUrb {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("IsoUrb")
            .field("endpoint", &self.header.endpoint)
            .field("frames", &self.frames)
            .finish()
    }
}

// The kernel holds the raw pointers only between submission and reaping, which the stream's
// lock orders.
unsafe impl Send for IsoUrb {}

impl IsoUrb {
    pub(super) fn new(endpoint: u8, bytes: usize) -> Box<Self> {
        let mut urb = Box::new(Self {
            header: UrbHeader {
                kind: URB_TYPE_ISO,
                endpoint,
                status: 0,
                flags: URB_ISO_ASAP,
                buffer: std::ptr::null_mut(),
                buffer_length: 0,
                actual_length: 0,
                start_frame: 0,
                packets: 0,
                error_count: 0,
                signal: 0,
                context: std::ptr::null_mut(),
            },
            packets: [IsoPacket::default(); URB_PACKETS],
            data: vec![0; bytes],
            frames: 0,
        });
        urb.header.buffer = urb.data.as_mut_ptr().cast();
        urb
    }

    /// Lays out `lengths` as its packets and returns its data to fill.
    pub(super) fn prepare(&mut self, lengths: &[u32]) -> &mut [u8] {
        let total = lengths.iter().sum::<u32>() as usize;
        for (packet, length) in self.packets.iter_mut().zip(lengths) {
            *packet = IsoPacket {
                length: *length,
                ..IsoPacket::default()
            };
        }
        self.header.packets = lengths.len() as libc::c_int;
        self.header.buffer_length = total as libc::c_int;
        self.header.status = 0;
        self.header.actual_length = 0;
        self.header.error_count = 0;
        &mut self.data[..total]
    }

    pub(super) fn status(&self) -> i32 {
        self.header.status
    }

    /// The packets as the transfer completed, and the data of each.
    pub(super) fn completed(&self) -> impl Iterator<Item = (&IsoPacket, &[u8])> {
        let mut offset = 0;
        self.packets[..self.header.packets.max(0) as usize]
            .iter()
            .map(move |packet| {
                let start = offset;
                offset += packet.length as usize;
                let data = &self.data[start..start + packet.actual_length as usize];
                (packet, data)
            })
    }

    pub(super) fn error_count(&self) -> i32 {
        self.header.error_count
    }

    fn address(&self) -> *mut libc::c_void {
        std::ptr::from_ref(&self.header).cast_mut().cast()
    }
}

/// An open USB device.
#[derive(Debug)]
pub(super) struct UsbFile {
    fd: OwnedFd,
}

fn check(result: libc::c_int) -> io::Result<libc::c_int> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

impl UsbFile {
    pub(super) fn new(fd: OwnedFd) -> Self {
        Self { fd }
    }

    fn ioctl<T>(&self, request: libc::Ioctl, argument: *mut T) -> io::Result<libc::c_int> {
        check(unsafe { libc::ioctl(self.fd.as_raw_fd(), request, argument) })
    }

    /// The device descriptor and each configuration's descriptors, as the kernel read them.
    pub(super) fn descriptors(&self) -> io::Result<Vec<u8>> {
        let mut data = vec![0; 64 * 1024];
        let read =
            unsafe { libc::pread(self.fd.as_raw_fd(), data.as_mut_ptr().cast(), data.len(), 0) };
        data.truncate(check(read as libc::c_int)? as usize);
        Ok(data)
    }

    /// A control request; `data` goes to the device unless `request_type` reads from it.
    pub(super) fn control(
        &self,
        request_type: u8,
        request: u8,
        value: u16,
        index: u16,
        data: &mut [u8],
    ) -> io::Result<usize> {
        let mut transfer = ControlTransfer {
            request_type,
            request,
            value,
            index,
            length: data.len() as u16,
            timeout_ms: 1000,
            data: data.as_mut_ptr().cast(),
        };
        self.ioctl(CONTROL, &raw mut transfer)
            .map(|length| length as usize)
    }

    /// Whether the device runs at high speed or faster.
    pub(super) fn high_speed(&self) -> io::Result<bool> {
        // USB_SPEED_HIGH and up; wireless USB counts as high speed.
        self.ioctl(GET_SPEED, std::ptr::null_mut::<libc::c_void>())
            .map(|speed| speed >= 3)
    }

    /// The configuration the device runs.
    pub(super) fn configuration(&self) -> io::Result<u8> {
        let mut value = [0u8; 1];
        self.control(0x80, 0x08, 0, 0, &mut value)?;
        Ok(value[0])
    }

    /// Lets the kernel bind its driver to `interface` again.
    pub(super) fn connect_driver(&self, interface: u8) -> io::Result<()> {
        self.interface_ioctl(interface, CONNECT)
    }

    /// Takes `interface` from its kernel driver; Ok when it has none.
    pub(super) fn disconnect_driver(&self, interface: u8) -> io::Result<()> {
        match self.interface_ioctl(interface, DISCONNECT) {
            Err(error) if error.raw_os_error() == Some(libc::ENODATA) => Ok(()),
            result => result,
        }
    }

    /// Changes the device's configuration; only while no driver has any of its interfaces.
    pub(super) fn set_configuration(&self, value: u8) -> io::Result<()> {
        let mut value = libc::c_uint::from(value);
        self.ioctl(SET_CONFIGURATION, &raw mut value).map(drop)
    }

    fn interface_ioctl(&self, interface: u8, code: libc::c_int) -> io::Result<()> {
        let mut command = InterfaceIoctl {
            interface: libc::c_int::from(interface),
            code,
            data: std::ptr::null_mut(),
        };
        self.ioctl(INTERFACE_IOCTL, &raw mut command).map(drop)
    }

    /// Takes `interface` from its kernel driver and claims it, at once: the kernel binds
    /// drivers to a new configuration's interfaces as soon as it's set.
    pub(super) fn disconnect_claim(&self, interface: u8) -> io::Result<()> {
        let mut claim = DisconnectClaim {
            interface: interface.into(),
            flags: 0,
            driver: [0; 256],
        };
        self.ioctl(DISCONNECT_CLAIM, &raw mut claim).map(drop)
    }

    pub(super) fn release(&self, interface: u8) -> io::Result<()> {
        let mut interface = libc::c_uint::from(interface);
        self.ioctl(RELEASE_INTERFACE, &raw mut interface).map(drop)
    }

    pub(super) fn set_interface(&self, interface: u8, alternate: u8) -> io::Result<()> {
        let mut setting = SetInterface {
            interface: interface.into(),
            alternate: alternate.into(),
        };
        self.ioctl(SET_INTERFACE, &raw mut setting).map(drop)
    }

    /// Queues `urb`; it stays where it is until it's reaped.
    pub(super) fn submit(&self, urb: &mut IsoUrb) -> io::Result<()> {
        let address = urb.address();
        self.ioctl(SUBMIT_URB, address).map(drop)
    }

    /// Cancels a queued `urb`; it still completes, to be reaped.
    pub(super) fn discard(&self, urb: &mut IsoUrb) {
        let address = urb.address();
        let _ = self.ioctl(DISCARD_URB, address);
    }

    /// The address of a completed transfer, if one is.
    pub(super) fn reap(&self) -> io::Result<Option<*mut libc::c_void>> {
        let mut completed = std::ptr::null_mut::<libc::c_void>();
        match self.ioctl(REAP_URB_NDELAY, &raw mut completed) {
            Ok(_) => Ok(Some(completed)),
            Err(error) if error.raw_os_error() == Some(libc::EAGAIN) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Waits up to `timeout_ms` for a transfer to complete.
    pub(super) fn wait(&self, timeout_ms: i32) -> io::Result<()> {
        let mut poll = libc::pollfd {
            fd: self.fd.as_raw_fd(),
            events: libc::POLLOUT,
            revents: 0,
        };
        check(unsafe { libc::poll(&raw mut poll, 1, timeout_ms) })?;
        if poll.revents & (libc::POLLERR | libc::POLLHUP) != 0 {
            return Err(io::Error::from_raw_os_error(libc::ENODEV));
        }
        Ok(())
    }
}

/// Whether `urb` is the transfer at `address`.
pub(super) fn is_urb(urb: &IsoUrb, address: *mut libc::c_void) -> bool {
    urb.address() == address
}
