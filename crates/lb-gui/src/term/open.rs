//! File and URL opening: the shared implementation and policy in [`lb_common::open`] (also used
//! by `lb open`). Re-exported so GUI call sites keep `term::open::*`.

pub use lb_common::open::*;
