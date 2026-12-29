//! Overloaded operators on `RValue`, enabled by the `operators` feature.
//! They cannot take a debug location: use `Context::new_binary_op` to give one.

use block::BinaryOp;
use object::{self, ToObject};
use rvalue::{self, RValue};
use std::mem;
use std::ops::{Add, BitAnd, BitOr, BitXor, Div, Mul, Rem, Shl, Shr, Sub};
use std::ptr;
use types;

use crate::with_lib_handle;

macro_rules! binary_operator_for {
    ($ty:ty, $name:ident, $op:expr) => {
        impl<'ctx> $ty for RValue<'ctx> {
            type Output = RValue<'ctx>;

            #[track_caller]
            fn $name(self, rhs: RValue<'ctx>) -> RValue<'ctx> {
                let ty = rhs.get_type();
                with_lib_handle(&self, |lib| unsafe {
                    let obj_ptr = object::get_ptr(&self.to_object());
                    let ctx_ptr = lib.gcc_jit_object_get_context(obj_ptr);
                    let ptr = lib.gcc_jit_context_new_binary_op(
                        ctx_ptr,
                        ptr::null_mut(),
                        mem::transmute::<BinaryOp, gccjit_sys::gcc_jit_binary_op>($op),
                        types::get_ptr(&ty),
                        rvalue::get_ptr(&self),
                        rvalue::get_ptr(&rhs),
                    );
                    rvalue::from_ptr(ptr)
                })
            }
        }
    };
}

// Operator overloads for ease of manipulation of rvalues
binary_operator_for!(Add, add, BinaryOp::Plus);
binary_operator_for!(Sub, sub, BinaryOp::Minus);
binary_operator_for!(Mul, mul, BinaryOp::Mult);
binary_operator_for!(Div, div, BinaryOp::Divide);
binary_operator_for!(Rem, rem, BinaryOp::Modulo);
binary_operator_for!(BitAnd, bitand, BinaryOp::BitwiseAnd);
binary_operator_for!(BitOr, bitor, BinaryOp::BitwiseOr);
binary_operator_for!(BitXor, bitxor, BinaryOp::BitwiseXor);
binary_operator_for!(Shl<RValue<'ctx>>, shl, BinaryOp::LShift);
binary_operator_for!(Shr<RValue<'ctx>>, shr, BinaryOp::RShift);
