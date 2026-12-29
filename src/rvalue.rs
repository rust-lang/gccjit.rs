use context::Context;
use field;
use field::Field;
use location;
use location::Location;
use lvalue;
use lvalue::LValue;
use object;
use object::{Object, ToObject};
use std::fmt;
use std::marker::PhantomData;
use std::ptr::{self, NonNull};
use types;
use types::Type;

use crate::{with_lib, with_lib_handle, with_lib_without_error_check};

/// An RValue is a value that may or may not have a storage address in gccjit.
/// RValues can be dereferenced, used for field accesses, and are the parameters
/// given to a majority of the gccjit API calls.
#[derive(Copy, Clone, Eq, Hash, PartialEq)]
pub struct RValue<'ctx> {
    marker: PhantomData<&'ctx Context<'ctx>>,
    ptr: NonNull<gccjit_sys::gcc_jit_rvalue>,
}

/// ToRValue is a trait implemented by types that can be converted to, or
/// treated as, an RValue.
pub trait ToRValue<'ctx> {
    fn to_rvalue(&self) -> RValue<'ctx>;
}

impl<'ctx> ToObject<'ctx> for RValue<'ctx> {
    fn to_object(&self) -> Object<'ctx> {
        with_lib_without_error_check(|lib| unsafe {
            object::from_ptr(lib.gcc_jit_rvalue_as_object(get_ptr(self)))
                .expect("Failed to get Object from RValue")
        })
    }
}

impl<'ctx> crate::ContextGetter<'ctx> for RValue<'ctx> {
    fn context(&self) -> crate::ContextRef<'ctx> {
        self.to_object().context()
    }
}

impl<'ctx> fmt::Debug for RValue<'ctx> {
    fn fmt<'a>(&self, fmt: &mut fmt::Formatter<'a>) -> Result<(), fmt::Error> {
        let obj = self.to_object();
        obj.fmt(fmt)
    }
}

impl<'ctx> ToRValue<'ctx> for RValue<'ctx> {
    fn to_rvalue(&self) -> RValue<'ctx> {
        unsafe { from_ptr(get_ptr(self)).expect("Failed to convert RValue to RValue") }
    }
}

impl<'ctx> RValue<'ctx> {
    /// Gets the type of this RValue.
    #[track_caller]
    pub fn get_type(&self) -> Type<'ctx> {
        with_lib_handle(self, |lib| unsafe {
            let ptr = lib.gcc_jit_rvalue_get_type(get_ptr(self));
            types::from_ptr(ptr)
        })
    }

    /// Sets the location of this RValue.
    #[cfg(feature = "master")]
    pub fn set_location(&self, loc: Location) {
        with_lib(self, |lib| unsafe {
            let loc_ptr = location::get_ptr(&loc);
            lib.gcc_jit_rvalue_set_location(get_ptr(self), loc_ptr);
        })
    }

    /// Change the type of this RValue.
    #[cfg(feature = "master")]
    pub fn set_type(&self, typ: Type<'ctx>) {
        with_lib(self, |lib| unsafe {
            let type_ptr = types::get_ptr(&typ);
            lib.gcc_jit_rvalue_set_type(get_ptr(self), type_ptr);
        })
    }

    /// Given an RValue x and a Field f, returns an RValue representing
    /// C's x.f.
    #[track_caller]
    pub fn access_field(&self, loc: Option<Location<'ctx>>, field: Field<'ctx>) -> RValue<'ctx> {
        let loc_ptr = match loc {
            Some(loc) => unsafe { location::get_ptr(&loc) },
            None => ptr::null_mut(),
        };
        with_lib_handle(self, |lib| unsafe {
            let ptr =
                lib.gcc_jit_rvalue_access_field(get_ptr(self), loc_ptr, field::get_ptr(&field));
            from_ptr(ptr)
        })
    }

    /// Given an RValue x and a Field f, returns an LValue representing
    /// C's x->f.
    #[track_caller]
    pub fn dereference_field(
        &self,
        loc: Option<Location<'ctx>>,
        field: Field<'ctx>,
    ) -> LValue<'ctx> {
        let loc_ptr = match loc {
            Some(loc) => unsafe { location::get_ptr(&loc) },
            None => ptr::null_mut(),
        };
        with_lib_handle(self, |lib| unsafe {
            let ptr = lib.gcc_jit_rvalue_dereference_field(
                get_ptr(self),
                loc_ptr,
                field::get_ptr(&field),
            );
            lvalue::from_ptr(ptr)
        })
    }

    /// Given a RValue x, returns an RValue that represents *x.
    #[track_caller]
    pub fn dereference(&self, loc: Option<Location<'ctx>>) -> LValue<'ctx> {
        let loc_ptr = match loc {
            Some(loc) => unsafe { location::get_ptr(&loc) },
            None => ptr::null_mut(),
        };
        with_lib_handle(self, |lib| unsafe {
            let ptr = lib.gcc_jit_rvalue_dereference(get_ptr(self), loc_ptr);
            lvalue::from_ptr(ptr)
        })
    }

    pub fn set_require_tail_call(&self, require_tail_call: bool) {
        with_lib(self, |lib| unsafe {
            lib.gcc_jit_rvalue_set_bool_require_tail_call(get_ptr(self), require_tail_call as _);
        })
    }

    /// Make this call, when it returns in memory, write its result directly to the destination it
    /// is assigned to. The callee must not access that destination other than through its result.
    #[cfg(feature = "master")]
    #[track_caller]
    pub fn set_return_slot_optimization(&self, return_slot_optimization: bool) {
        with_lib(self, |lib| unsafe {
            lib.gcc_jit_rvalue_set_bool_return_slot_optimization(
                get_ptr(self),
                return_slot_optimization as _,
            );
        })
    }
}

pub unsafe fn from_ptr<'ctx>(ptr: *mut gccjit_sys::gcc_jit_rvalue) -> Option<RValue<'ctx>> {
    Some(RValue {
        marker: PhantomData,
        ptr: NonNull::new(ptr)?,
    })
}

pub unsafe fn get_ptr<'ctx>(rvalue: &RValue<'ctx>) -> *mut gccjit_sys::gcc_jit_rvalue {
    rvalue.ptr.as_ptr()
}
