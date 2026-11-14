//! Thread scheduling classes (`pthread_set_qos_class_self_np`).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Qos {
    UserInteractive = 0x21,
    UserInitiated = 0x19,
    Default = 0x15,
}

unsafe extern "C" {
    fn pthread_set_qos_class_self_np(qos: u32, relative_priority: i32) -> i32;
}

/// Sets the calling thread's QoS class. Returns the errno-style result (0 on success).
pub fn set_current_qos(qos: Qos) -> i32 {
    // SAFETY: affects only the calling thread.
    unsafe { pthread_set_qos_class_self_np(qos as u32, 0) }
}
