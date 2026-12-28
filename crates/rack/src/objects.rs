//! The small objects a VST3 plug-in expects from its host.
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::{CStr, CString, c_char, c_void},
    ptr,
    sync::mpsc::SyncSender,
};
use vst3::{
    Class, ComWrapper, Interface,
    Steinberg::{Vst::*, *},
};

/// A byte stream in memory, for saving and restoring settings.
#[derive(Default)]
pub struct Memory {
    pub data: RefCell<Vec<u8>>,
    at: Cell<usize>,
}
impl Memory {
    pub fn new(data: Vec<u8>) -> Self {
        Self {
            data: RefCell::new(data),
            at: Cell::new(0),
        }
    }
}
impl Class for Memory {
    type Interfaces = (IBStream,);
}
/// Far more than any plug-in keeps. Protects against a broken length.
const LIMIT: usize = 256 << 20;
impl IBStreamTrait for Memory {
    unsafe fn read(&self, buffer: *mut c_void, size: int32, read: *mut int32) -> tresult {
        let data = self.data.borrow();
        let from = self.at.get().min(data.len());
        let n = (size.max(0) as usize).min(data.len() - from);
        unsafe {
            ptr::copy_nonoverlapping(data[from..].as_ptr(), buffer.cast(), n);
            if !read.is_null() {
                *read = n as int32;
            }
        }
        self.at.set(from + n);
        kResultOk
    }
    unsafe fn write(&self, buffer: *mut c_void, size: int32, written: *mut int32) -> tresult {
        let n = size.max(0) as usize;
        let from = self.at.get();
        if from.saturating_add(n) > LIMIT {
            return kResultFalse;
        }
        let mut data = self.data.borrow_mut();
        if data.len() < from + n {
            data.resize(from + n, 0);
        }
        unsafe {
            ptr::copy_nonoverlapping(buffer.cast::<u8>(), data[from..].as_mut_ptr(), n);
            if !written.is_null() {
                *written = size;
            }
        }
        self.at.set(from + n);
        kResultOk
    }
    unsafe fn seek(&self, by: int64, mode: int32, result: *mut int64) -> tresult {
        let base = match mode as u32 {
            m if m == IBStream_::IStreamSeekMode_::kIBSeekSet as u32 => 0,
            m if m == IBStream_::IStreamSeekMode_::kIBSeekCur as u32 => self.at.get() as i64,
            m if m == IBStream_::IStreamSeekMode_::kIBSeekEnd as u32 => {
                self.data.borrow().len() as i64
            }
            _ => return kInvalidArgument,
        };
        let to = base.saturating_add(by).clamp(0, LIMIT as i64);
        self.at.set(to as usize);
        if !result.is_null() {
            unsafe { *result = to };
        }
        kResultOk
    }
    unsafe fn tell(&self, at: *mut int64) -> tresult {
        if at.is_null() {
            return kInvalidArgument;
        }
        unsafe { *at = self.at.get() as i64 };
        kResultOk
    }
}

enum Value {
    Int(i64),
    Float(f64),
    Text(Vec<TChar>),
    Bytes(Vec<u8>),
}

#[derive(Default)]
pub struct Attributes(RefCell<HashMap<CString, Value>>);
impl Class for Attributes {
    type Interfaces = (IAttributeList,);
}
impl Attributes {
    fn put(&self, id: *const c_char, value: Value) -> tresult {
        if id.is_null() {
            return kInvalidArgument;
        }
        self.0
            .borrow_mut()
            .insert(unsafe { CStr::from_ptr(id) }.to_owned(), value);
        kResultOk
    }
    fn get<T>(&self, id: *const c_char, to: *mut T, pick: impl Fn(&Value) -> Option<T>) -> tresult {
        if id.is_null() || to.is_null() {
            return kInvalidArgument;
        }
        match self
            .0
            .borrow()
            .get(unsafe { CStr::from_ptr(id) })
            .and_then(pick)
        {
            Some(v) => {
                unsafe { *to = v };
                kResultOk
            }
            None => kResultFalse,
        }
    }
}
impl IAttributeListTrait for Attributes {
    unsafe fn setInt(&self, id: *const c_char, value: int64) -> tresult {
        self.put(id, Value::Int(value))
    }
    unsafe fn getInt(&self, id: *const c_char, value: *mut int64) -> tresult {
        self.get(id, value, |v| {
            if let Value::Int(v) = v {
                Some(*v)
            } else {
                None
            }
        })
    }
    unsafe fn setFloat(&self, id: *const c_char, value: f64) -> tresult {
        self.put(id, Value::Float(value))
    }
    unsafe fn getFloat(&self, id: *const c_char, value: *mut f64) -> tresult {
        self.get(id, value, |v| {
            if let Value::Float(v) = v {
                Some(*v)
            } else {
                None
            }
        })
    }
    unsafe fn setString(&self, id: *const c_char, text: *const TChar) -> tresult {
        if text.is_null() {
            return kInvalidArgument;
        }
        let n = (0..1 << 20)
            .take_while(|&i| unsafe { *text.add(i) } != 0)
            .count();
        let mut text = unsafe { std::slice::from_raw_parts(text, n) }.to_vec();
        text.push(0);
        self.put(id, Value::Text(text))
    }
    unsafe fn getString(&self, id: *const c_char, text: *mut TChar, size: uint32) -> tresult {
        if id.is_null() || text.is_null() || size < 2 {
            return kInvalidArgument;
        }
        let list = self.0.borrow();
        let Some(Value::Text(v)) = list.get(unsafe { CStr::from_ptr(id) }) else {
            return kResultFalse;
        };
        let n = (v.len() - 1).min(size as usize / 2 - 1);
        unsafe {
            ptr::copy_nonoverlapping(v.as_ptr(), text, n);
            *text.add(n) = 0;
        }
        kResultOk
    }
    unsafe fn setBinary(&self, id: *const c_char, data: *const c_void, size: uint32) -> tresult {
        if data.is_null() && size > 0 {
            return kInvalidArgument;
        }
        let bytes = if size == 0 {
            vec![]
        } else {
            unsafe { std::slice::from_raw_parts(data.cast(), size as usize) }.to_vec()
        };
        self.put(id, Value::Bytes(bytes))
    }
    unsafe fn getBinary(
        &self,
        id: *const c_char,
        data: *mut *const c_void,
        size: *mut uint32,
    ) -> tresult {
        if id.is_null() || data.is_null() || size.is_null() {
            return kInvalidArgument;
        }
        let list = self.0.borrow();
        let Some(Value::Bytes(v)) = list.get(unsafe { CStr::from_ptr(id) }) else {
            return kResultFalse;
        };
        // Valid until the attribute is replaced or the list is released, as the interface says.
        unsafe {
            *data = v.as_ptr().cast();
            *size = v.len() as uint32;
        }
        kResultOk
    }
}

struct Message {
    id: RefCell<CString>,
    list: ComWrapper<Attributes>,
}
impl Class for Message {
    type Interfaces = (IMessage,);
}
impl IMessageTrait for Message {
    unsafe fn getMessageID(&self) -> FIDString {
        self.id.borrow().as_ptr()
    }
    unsafe fn setMessageID(&self, id: FIDString) {
        *self.id.borrow_mut() = if id.is_null() {
            CString::default()
        } else {
            unsafe { CStr::from_ptr(id) }.to_owned()
        };
    }
    unsafe fn getAttributes(&self) -> *mut IAttributeList {
        // The message keeps the list alive. The caller gets no reference of its own.
        self.list
            .as_com_ref::<IAttributeList>()
            .map_or(ptr::null_mut(), |r| r.as_ptr())
    }
}

/// Says who the host is, and makes the messages a plug-in sends between its two halves.
pub struct Application;
impl Class for Application {
    type Interfaces = (IHostApplication,);
}
impl IHostApplicationTrait for Application {
    unsafe fn getName(&self, name: *mut String128) -> tresult {
        if name.is_null() {
            return kInvalidArgument;
        }
        let mut text = [0; 128];
        for (to, c) in text.iter_mut().zip("U.N. DeNoise".encode_utf16()) {
            *to = c as TChar;
        }
        unsafe { *name = text };
        kResultOk
    }
    unsafe fn createInstance(
        &self,
        class: *mut TUID,
        _: *mut TUID,
        object: *mut *mut c_void,
    ) -> tresult {
        if class.is_null() || object.is_null() {
            return kInvalidArgument;
        }
        let class = unsafe { *class }.map(|c| c as u8);
        let made: Option<*mut c_void> = if class == IMessage::IID {
            let message = Message {
                id: RefCell::default(),
                list: ComWrapper::new(Attributes::default()),
            };
            ComWrapper::new(message)
                .to_com_ptr::<IMessage>()
                .map(|p| p.into_raw().cast())
        } else if class == IAttributeList::IID {
            ComWrapper::new(Attributes::default())
                .to_com_ptr::<IAttributeList>()
                .map(|p| p.into_raw().cast())
        } else {
            None
        };
        unsafe { *object = made.unwrap_or(ptr::null_mut()) };
        if made.is_some() {
            kResultOk
        } else {
            kNoInterface
        }
    }
}

/// One turn of a knob: parameter and value from 0 to 1.
pub type Edit = (ParamID, ParamValue);

/// Receives what the user does in the plug-in's window.
pub struct Handler {
    pub edits: SyncSender<Edit>,
    /// Counts changes worth saving.
    pub changes: std::sync::atomic::AtomicU32,
}
impl Class for Handler {
    type Interfaces = (IComponentHandler,);
}
impl Handler {
    fn touch(&self) -> tresult {
        self.changes
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        kResultOk
    }
}
impl IComponentHandlerTrait for Handler {
    unsafe fn beginEdit(&self, _: ParamID) -> tresult {
        kResultOk
    }
    unsafe fn performEdit(&self, id: ParamID, value: ParamValue) -> tresult {
        // When the queue is full the audio side is far behind. The final value still comes with a later edit.
        let _ = self.edits.try_send((id, value));
        self.touch()
    }
    unsafe fn endEdit(&self, _: ParamID) -> tresult {
        self.touch()
    }
    unsafe fn restartComponent(&self, _: int32) -> tresult {
        self.touch()
    }
}

/// Changes of one parameter within one hop. Only the newest value counts.
#[derive(Default)]
pub struct Queue {
    id: Cell<ParamID>,
    value: Cell<ParamValue>,
    filled: Cell<bool>,
}
impl Class for Queue {
    type Interfaces = (IParamValueQueue,);
}
impl IParamValueQueueTrait for Queue {
    unsafe fn getParameterId(&self) -> ParamID {
        self.id.get()
    }
    unsafe fn getPointCount(&self) -> int32 {
        self.filled.get().into()
    }
    unsafe fn getPoint(&self, index: int32, offset: *mut int32, value: *mut ParamValue) -> tresult {
        if index != 0 || !self.filled.get() || offset.is_null() || value.is_null() {
            return kInvalidArgument;
        }
        unsafe {
            *offset = 0;
            *value = self.value.get();
        }
        kResultOk
    }
    unsafe fn addPoint(&self, _: int32, value: ParamValue, index: *mut int32) -> tresult {
        self.value.set(value);
        self.filled.set(true);
        if !index.is_null() {
            unsafe { *index = 0 };
        }
        kResultOk
    }
}

/// The parameter changes of one hop, without allocating on the audio thread.
pub struct Changes {
    queues: Vec<ComWrapper<Queue>>,
    used: Cell<usize>,
}
impl Class for Changes {
    type Interfaces = (IParameterChanges,);
}
impl Default for Changes {
    fn default() -> Self {
        Self {
            queues: (0..256)
                .map(|_| ComWrapper::new(Queue::default()))
                .collect(),
            used: Cell::new(0),
        }
    }
}
impl Changes {
    pub fn clear(&self) {
        self.used.set(0);
    }
    fn queue(&self, id: ParamID) -> Option<(usize, &ComWrapper<Queue>)> {
        let used = self.used.get();
        let at = self.queues[..used]
            .iter()
            .position(|q| q.id.get() == id)
            .unwrap_or(used);
        let queue = self.queues.get(at)?;
        if at == used {
            queue.id.set(id);
            queue.filled.set(false);
            self.used.set(used + 1);
        }
        Some((at, queue))
    }
    /// False when no more parameters fit into this hop.
    pub fn set(&self, (id, value): Edit) -> bool {
        self.queue(id).is_some_and(|(_, q)| {
            q.value.set(value);
            q.filled.set(true);
            true
        })
    }
    pub fn each(&self) -> impl Iterator<Item = Edit> {
        self.queues[..self.used.get()]
            .iter()
            .filter(|q| q.filled.get())
            .map(|q| (q.id.get(), q.value.get()))
    }
}
impl IParameterChangesTrait for Changes {
    unsafe fn getParameterCount(&self) -> int32 {
        self.used.get() as int32
    }
    unsafe fn getParameterData(&self, index: int32) -> *mut IParamValueQueue {
        let queue = usize::try_from(index)
            .ok()
            .and_then(|i| self.queues[..self.used.get()].get(i));
        queue
            .and_then(|q| q.as_com_ref::<IParamValueQueue>())
            .map_or(ptr::null_mut(), |r| r.as_ptr())
    }
    unsafe fn addParameterData(
        &self,
        id: *const ParamID,
        index: *mut int32,
    ) -> *mut IParamValueQueue {
        if id.is_null() {
            return ptr::null_mut();
        }
        let Some((at, queue)) = self.queue(unsafe { *id }) else {
            return ptr::null_mut();
        };
        if !index.is_null() {
            unsafe { *index = at as int32 };
        }
        queue
            .as_com_ref::<IParamValueQueue>()
            .map_or(ptr::null_mut(), |r| r.as_ptr())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stream_reads_back_what_was_written_anywhere() {
        let m = Memory::default();
        let (mut n, mut at) = (0, 0i64);
        unsafe {
            m.write(b"hello".as_ptr() as _, 5, &mut n);
            m.seek(-4, IBStream_::IStreamSeekMode_::kIBSeekEnd, &mut at);
            assert_eq!((n, at), (5, 1));
            m.write(b"ELP".as_ptr() as _, 3, ptr::null_mut());
            m.seek(0, IBStream_::IStreamSeekMode_::kIBSeekSet, ptr::null_mut());
            let mut back = [0u8; 9];
            m.read(back.as_mut_ptr().cast(), 9, &mut n);
            assert_eq!((&back[..5], n), (&b"hELPo"[..], 5));
        }
    }

    #[test]
    fn a_hop_keeps_the_newest_value_of_each_parameter() {
        let c = Changes::default();
        assert!(c.set((7, 0.1)) && c.set((9, 0.5)) && c.set((7, 0.2)));
        assert_eq!(c.each().collect::<Vec<_>>(), [(7, 0.2), (9, 0.5)]);
        c.clear();
        assert_eq!(c.each().count(), 0);
        assert!((0..256).all(|i| c.set((i, 0.))));
        assert!(!c.set((1000, 0.)));
    }

    #[test]
    fn messages_carry_attributes_between_the_halves() {
        let host = ComWrapper::new(Application)
            .to_com_ptr::<IHostApplication>()
            .unwrap();
        let mut id: TUID = IMessage::IID.map(|b| b as _);
        let mut object = ptr::null_mut();
        unsafe {
            let class = &raw mut id;
            assert_eq!(host.createInstance(class, class, &mut object), kResultOk);
            let message = vst3::ComPtr::<IMessage>::from_raw(object.cast()).unwrap();
            message.setMessageID(c"level".as_ptr());
            assert_eq!(CStr::from_ptr(message.getMessageID()), c"level");
            let list = vst3::ComRef::<IAttributeList>::from_raw(message.getAttributes()).unwrap();
            list.setFloat(c"db".as_ptr(), -6.5);
            let mut db = 0.;
            assert_eq!(list.getFloat(c"db".as_ptr(), &mut db), kResultOk);
            assert_eq!(db, -6.5);
            assert_ne!(list.getInt(c"db".as_ptr(), &mut 0), kResultOk);
        }
    }
}
