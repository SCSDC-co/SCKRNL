use crate::{println, sched::wait_for_wake};

pub extern "C" fn thread_reaper(_: u64) {
    wait_for_wake();
    loop {
        println!("Reaping");
        while let Some(thread) = super::take_dead() {
            thread.destroy();
        }
        wait_for_wake();
    }
}
