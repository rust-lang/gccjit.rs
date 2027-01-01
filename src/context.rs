use std::ffi::{c_void, CStr, CString};
use std::marker::PhantomData;
use std::mem;
use std::os::raw::{c_int, c_long, c_ulong};
use std::ptr::{self, NonNull};
use std::str::Utf8Error;

use gccjit_sys::gcc_jit_bool_option::*;
use gccjit_sys::gcc_jit_int_option::*;
use gccjit_sys::gcc_jit_str_option::*;

use block::{self, BinaryOp, Block, ComparisonOp, UnaryOp};
use field::{self, Field};
use function::{self, Function, FunctionType};
use location::{self, Location};
use lvalue::{self, LValue};
use object::{self, Object, ToObject};
use parameter::{self, Parameter};
use rvalue::{self, RValue, ToRValue};
use structs::{self, Struct};
#[cfg(feature = "master")]
use target_info::{self, TargetInfo};
use types;
use Type;

use crate::{with_lib, with_lib_handle, with_lib_without_error_check};

pub(crate) trait ContextGetter<'ctx> {
    fn context(&self) -> crate::ContextRef<'ctx>;
}

impl<'ctx> ContextGetter<'ctx> for Context<'ctx> {
    fn context(&self) -> crate::ContextRef<'ctx> {
        unsafe {
            crate::ContextRef {
                context: std::mem::ManuallyDrop::new(
                    from_ptr(get_ptr(self)).expect("Failed to get Context from Context"),
                ),
            }
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub enum GlobalKind {
    Exported,
    Internal,
    Imported,
}

/// Represents an optimization level that the JIT compiler
/// will use when compiling your code.
#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub enum OptimizationLevel {
    /// No optimizations are applied.
    None,
    /// Optimizies for both speed and code size, but doesn't apply
    /// any optimizations that take extended periods of time.
    Limited,
    /// Performs all optimizations that do not involve a tradeoff
    /// of code size for speed.
    Standard,
    /// Performs all optimizations at the Standard level, as well
    /// as function inlining, loop vectorization, some loop unrolling,
    /// and various other optimizations.
    Aggressive,
}

/// This enum indicates to gccjit the format of the output
/// code that is written out by compile_to_file.
#[repr(C)]
#[derive(Copy, Clone)]
pub enum OutputKind {
    /// Outputs an assembly file (.S)
    Assembler,
    /// Outputs an object file (.o)
    ObjectFile,
    /// Outputs a dynamic library (.so)
    DynamicLibrary,
    /// Outputs an executable
    Executable,
}

/// Represents a successful compilation of a context. This type
/// provides the means to access compiled functions and globals.
/// JIT compiled functions are exposted to Rust as an extern "C" function
/// pointer.
pub struct CompileResult {
    ptr: NonNull<gccjit_sys::gcc_jit_result>,
}

impl CompileResult {
    /// Gets a function pointer to a JIT compiled function. If the function
    /// does not exist (wasn't compiled by the Context that produced this
    /// CompileResult), this function returns a null pointer.
    ///
    /// It is the caller's responsibility to ensure that this pointer is not used
    /// past the lifetime of the CompileResult object. Second, it is
    /// the caller's responsibility to check whether or not the pointer
    /// is null. It is also expected that the caller of this function
    /// will transmute this pointer to a function pointer type.
    pub fn get_function<S: AsRef<str>>(&self, name: S) -> Option<NonNull<()>> {
        let c_str = CString::new(name.as_ref()).unwrap();
        NonNull::new(with_lib_without_error_check(|lib| unsafe {
            let func = lib.gcc_jit_result_get_code(self.get_ptr(), c_str.as_ptr());
            mem::transmute(func)
        }))
    }

    /// Gets a pointer to a global variable that lives on the JIT heap.
    ///
    /// It is the caller's responsibility
    /// to ensure that the pointer is not used past the lifetime of the
    /// CompileResult object. It is also the caller's responsibility to
    /// check whether or not the returned pointer is null.
    pub fn get_global<S: AsRef<str>>(&self, name: S) -> Option<NonNull<()>> {
        let c_str = CString::new(name.as_ref()).unwrap();
        NonNull::new(with_lib_without_error_check(|lib| unsafe {
            let ptr = lib.gcc_jit_result_get_global(self.get_ptr(), c_str.as_ptr());
            mem::transmute(ptr)
        }))
    }

    pub(crate) fn get_ptr(&self) -> *mut gccjit_sys::gcc_jit_result {
        self.ptr.as_ptr()
    }
}

impl Drop for CompileResult {
    fn drop(&mut self) {
        with_lib_without_error_check(|lib| unsafe {
            lib.gcc_jit_result_release(self.get_ptr());
        })
    }
}

pub struct Case<'ctx> {
    marker: PhantomData<&'ctx Case<'ctx>>,
    ptr: NonNull<gccjit_sys::gcc_jit_case>,
}

impl<'ctx> ToObject<'ctx> for Case<'ctx> {
    fn to_object(&self) -> Object<'ctx> {
        with_lib_without_error_check(|lib| unsafe {
            let ptr = lib.gcc_jit_case_as_object(self.get_ptr());
            object::from_ptr(ptr).expect("Failed to get Object from Case")
        })
    }
}

impl<'ctx> ContextGetter<'ctx> for Case<'ctx> {
    fn context(&self) -> crate::ContextRef<'ctx> {
        self.to_object().context()
    }
}

impl<'ctx> Case<'ctx> {
    pub(crate) fn get_ptr(&self) -> *mut gccjit_sys::gcc_jit_case {
        self.ptr.as_ptr()
    }
}

/// Wrapper around a GCC JIT context object that keeps
/// the state of the JIT compiler. In GCCJIT, this object
/// is responsible for all memory management of JIT data
/// structures, and as such anything made from this context
/// must have a lifetime strictly less than this object.
///
/// It's possible to create a child context from a parent context.
/// In that case, the child context must have a lifetime strictly
/// less than the parent context.
#[derive(Debug)]
pub struct Context<'ctx> {
    marker: PhantomData<&'ctx Context<'ctx>>,
    ptr: NonNull<gccjit_sys::gcc_jit_context>,
}

impl Default for Context<'static> {
    fn default() -> Context<'static> {
        with_lib_without_error_check(|lib| unsafe {
            Context {
                marker: PhantomData,
                ptr: NonNull::new(lib.gcc_jit_context_acquire())
                    .expect("failed to acquire gccjit context"),
            }
        })
    }
}

impl<'ctx> Context<'ctx> {
    /// Sets the program name reported by the JIT.
    pub fn set_program_name<S: AsRef<str>>(&self, name: S) {
        let name_ref = name.as_ref();
        let c_str = CString::new(name_ref).unwrap();
        with_lib(self, |lib| unsafe {
            lib.gcc_jit_context_set_str_option(
                get_ptr(self),
                GCC_JIT_STR_OPTION_PROGNAME,
                c_str.as_ptr(),
            );
        })
    }

    pub fn add_command_line_option<S: AsRef<str>>(&self, name: S) {
        let c_str = CString::new(name.as_ref()).unwrap();
        with_lib(self, |lib| unsafe {
            lib.gcc_jit_context_add_command_line_option(get_ptr(self), c_str.as_ptr())
        })
    }

    pub fn add_driver_option<S: AsRef<str>>(&self, name: S) {
        let c_str = CString::new(name.as_ref()).unwrap();
        with_lib(self, |lib| unsafe {
            lib.gcc_jit_context_add_driver_option(get_ptr(self), c_str.as_ptr())
        })
    }

    /// Sets the optimization level that the JIT compiler will use.
    /// The higher the optimization level, the longer compilation will
    /// take.
    pub fn set_optimization_level(&self, level: OptimizationLevel) {
        with_lib(self, |lib| unsafe {
            lib.gcc_jit_context_set_int_option(
                get_ptr(self),
                GCC_JIT_INT_OPTION_OPTIMIZATION_LEVEL,
                level as i32,
            );
        })
    }

    #[cfg(feature = "master")]
    pub fn set_output_ident(&self, ident: &str) {
        let c_str = CString::new(ident).unwrap();
        with_lib(self, |lib| unsafe {
            lib.gcc_jit_context_set_output_ident(get_ptr(self), c_str.as_ptr());
        })
    }

    #[cfg(feature = "master")]
    pub fn set_special_chars_allowed_in_func_names(&self, value: &str) {
        let c_str = CString::new(value).unwrap();
        with_lib(self, |lib| unsafe {
            lib.gcc_jit_context_set_str_option(
                get_ptr(self),
                GCC_JIT_STR_OPTION_SPECIAL_CHARS_IN_FUNC_NAMES,
                c_str.as_ptr(),
            );
        })
    }

    pub fn set_debug_info(&self, value: bool) {
        with_lib(self, |lib| unsafe {
            lib.gcc_jit_context_set_bool_option(
                get_ptr(self),
                GCC_JIT_BOOL_OPTION_DEBUGINFO,
                value as i32,
            );
        })
    }

    pub fn set_keep_intermediates(&self, value: bool) {
        with_lib(self, |lib| unsafe {
            lib.gcc_jit_context_set_bool_option(
                get_ptr(self),
                GCC_JIT_BOOL_OPTION_KEEP_INTERMEDIATES,
                value as i32,
            );
        })
    }

    pub fn set_print_errors_to_stderr(&self, enabled: bool) {
        with_lib(self, |lib| unsafe {
            lib.gcc_jit_context_set_bool_print_errors_to_stderr(get_ptr(self), enabled as c_int);
        })
    }

    pub fn set_dump_everything(&self, value: bool) {
        with_lib(self, |lib| unsafe {
            lib.gcc_jit_context_set_bool_option(
                get_ptr(self),
                GCC_JIT_BOOL_OPTION_DUMP_EVERYTHING,
                value as i32,
            );
        })
    }

    pub fn set_dump_initial_gimple(&self, value: bool) {
        with_lib(self, |lib| unsafe {
            lib.gcc_jit_context_set_bool_option(
                get_ptr(self),
                GCC_JIT_BOOL_OPTION_DUMP_INITIAL_GIMPLE,
                value as i32,
            );
        })
    }

    /// When set to true, dumps the code that the JIT generates to standard
    /// out during compilation.
    pub fn set_dump_code_on_compile(&self, value: bool) {
        with_lib(self, |lib| unsafe {
            lib.gcc_jit_context_set_bool_option(
                get_ptr(self),
                GCC_JIT_BOOL_OPTION_DUMP_GENERATED_CODE,
                value as i32,
            );
        })
    }

    pub fn set_allow_unreachable_blocks(&self, value: bool) {
        with_lib(self, |lib| unsafe {
            lib.gcc_jit_context_set_bool_allow_unreachable_blocks(get_ptr(self), value as i32);
        })
    }

    /// Compiles the context and returns a CompileResult that contains
    /// the means to access functions and globals that have currently
    /// been JIT compiled. A failure returns libgccjit's error message, in debug and release
    /// builds alike.
    pub fn compile(&self) -> Result<CompileResult, String> {
        let result = with_lib_without_error_check(|lib| unsafe {
            NonNull::new(lib.gcc_jit_context_compile(get_ptr(self)))
                .map(|ptr| CompileResult { ptr })
        });
        result.ok_or_else(|| self.compile_error("gcc_jit_context_compile"))
    }

    /// Compiles the context and saves the result to a file. The
    /// type of the file is controlled by the OutputKind parameter.
    /// A failure, which can come from the compiled code or from the tools GCC runs, returns
    /// libgccjit's error message, in debug and release builds alike.
    pub fn compile_to_file<S: AsRef<str>>(&self, kind: OutputKind, file: S) -> Result<(), String> {
        with_lib_without_error_check(|lib| unsafe {
            let file_ref = file.as_ref();
            let cstr = CString::new(file_ref).unwrap();
            lib.gcc_jit_context_compile_to_file(
                get_ptr(self),
                mem::transmute::<OutputKind, gccjit_sys::gcc_jit_output_kind>(kind),
                cstr.as_ptr(),
            );
        });
        if crate::has_errors(self) {
            return Err(self.compile_error("gcc_jit_context_compile_to_file"));
        }
        Ok(())
    }

    /// Returns the message of a compilation by `function` that failed.
    fn compile_error(&self, function: &str) -> String {
        // A warning can come after the error, so the last message is not always the error.
        match self.get_first_error() {
            Ok(Some(error)) => error.to_string(),
            Ok(None) => format!("{function} failed (libgccjit recorded no error; see stderr)"),
            Err(error) => format!("libgccjit's error message is not valid UTF-8: {error}"),
        }
    }

    #[cfg(feature = "master")]
    #[track_caller]
    pub fn get_target_info(&self) -> TargetInfo {
        with_lib_handle(self, |lib| unsafe {
            target_info::from_ptr(lib.gcc_jit_context_get_target_info(get_ptr(self)))
        })
    }

    /// Creates a new child context from this context. The child context
    /// is a fully-featured context, but it has a lifetime that is strictly
    /// less than the lifetime that spawned it.
    #[track_caller]
    pub fn new_child_context<'b>(&'b self) -> Context<'b> {
        with_lib_handle(self, |lib| unsafe {
            Some(Context {
                marker: PhantomData,
                ptr: NonNull::new(lib.gcc_jit_context_new_child_context(get_ptr(self)))?,
            })
        })
    }

    #[track_caller]
    pub fn new_case<S: ToRValue<'ctx>, T: ToRValue<'ctx>>(
        &self,
        min_value: S,
        max_value: T,
        dest_block: Block<'ctx>,
    ) -> Case<'ctx> {
        let min_value = min_value.to_rvalue();
        let max_value = max_value.to_rvalue();
        with_lib_handle(self, |lib| unsafe {
            Some(Case {
                marker: PhantomData,
                ptr: NonNull::new(lib.gcc_jit_context_new_case(
                    get_ptr(self),
                    rvalue::get_ptr(&min_value),
                    rvalue::get_ptr(&max_value),
                    block::get_ptr(&dest_block),
                ))?,
            })
        })
    }

    /// Creates a new location for use by gdb when debugging a JIT compiled
    /// program. The filename, line, and col are used by gdb to "show" your
    /// source when in a debugger.
    pub fn new_location<'a, S: AsRef<str>>(
        &'a self,
        filename: S,
        line: i32,
        col: i32,
    ) -> Location<'a> {
        with_lib(self, |lib| unsafe {
            let filename_ref = filename.as_ref();
            let cstr = CString::new(filename_ref).unwrap();
            let ptr = lib.gcc_jit_context_new_location(get_ptr(self), cstr.as_ptr(), line, col);
            location::from_ptr(ptr)
        })
    }

    #[track_caller]
    pub fn new_global<'a, S: AsRef<str>>(
        &self,
        loc: Option<Location<'a>>,
        kind: GlobalKind,
        ty: Type<'a>,
        name: S,
    ) -> LValue<'a> {
        with_lib_handle(self, |lib| unsafe {
            let loc_ptr = match loc {
                Some(loc) => location::get_ptr(&loc),
                None => ptr::null_mut(),
            };
            let cstr = CString::new(name.as_ref()).unwrap();
            let ptr = lib.gcc_jit_context_new_global(
                get_ptr(self),
                loc_ptr,
                mem::transmute::<GlobalKind, gccjit_sys::gcc_jit_global_kind>(kind),
                types::get_ptr(&ty),
                cstr.as_ptr(),
            );
            lvalue::from_ptr(ptr)
        })
    }

    /// Constructs a new type for any type that implements the Typeable trait.
    /// This library only provides a handful of implementations of Typeable
    /// for some primitive types - utilizers of this library are encouraged
    /// to provide their own types that implement Typeable for ease of type
    /// creation.
    #[track_caller]
    pub fn new_type<'a, T: types::Typeable>(&'a self) -> types::Type<'a> {
        <T as types::Typeable>::get_type(self)
    }

    #[track_caller]
    pub fn new_c_type<'a>(&'a self, c_type: CType) -> types::Type<'a> {
        with_lib_handle(self, |lib| unsafe {
            let ptr = lib.gcc_jit_context_get_type(get_ptr(self), c_type.to_sys());
            types::from_ptr(ptr)
        })
    }

    #[track_caller]
    pub fn new_int_type<'a>(&'a self, num_bytes: i32, signed: bool) -> types::Type<'a> {
        with_lib_handle(self, |lib| unsafe {
            let ctx_ptr = get_ptr(self);
            let ptr = lib.gcc_jit_context_get_int_type(ctx_ptr, num_bytes, signed as i32);
            types::from_ptr(ptr)
        })
    }

    /// Constructs a new field with an optional source location, type, and name.
    /// This field can be used to compose unions or structs.
    #[track_caller]
    pub fn new_field<'a, S: AsRef<str>>(
        &'a self,
        loc: Option<Location<'a>>,
        ty: types::Type<'a>,
        name: S,
    ) -> Field<'a> {
        let name_ref = name.as_ref();
        let loc_ptr = match loc {
            Some(loc) => unsafe { location::get_ptr(&loc) },
            None => ptr::null_mut(),
        };
        with_lib_handle(self, |lib| unsafe {
            let cstr = CString::new(name_ref).unwrap();
            let ptr = lib.gcc_jit_context_new_field(
                get_ptr(self),
                loc_ptr,
                types::get_ptr(&ty),
                cstr.as_ptr(),
            );
            field::from_ptr(ptr)
        })
    }

    /// Constructs a new array type with a given base element type and a
    /// size.
    #[track_caller]
    pub fn new_array_type<'a>(
        &'a self,
        loc: Option<Location<'a>>,
        ty: types::Type<'a>,
        num_elements: u64,
    ) -> types::Type<'a> {
        let loc_ptr = match loc {
            Some(loc) => unsafe { location::get_ptr(&loc) },
            None => ptr::null_mut(),
        };
        with_lib_handle(self, |lib| unsafe {
            let ptr = lib.gcc_jit_context_new_array_type(
                get_ptr(self),
                loc_ptr,
                types::get_ptr(&ty),
                num_elements as c_ulong,
            );
            types::from_ptr(ptr)
        })
    }

    /// Constructs a new array type with a given base element type and a
    /// size.
    #[cfg(feature = "master")]
    #[track_caller]
    pub fn new_array_type_u64<'a>(
        &'a self,
        loc: Option<Location<'a>>,
        ty: types::Type<'a>,
        num_elements: u64,
    ) -> types::Type<'a> {
        let loc_ptr = match loc {
            Some(loc) => unsafe { location::get_ptr(&loc) },
            None => ptr::null_mut(),
        };
        with_lib_handle(self, |lib| unsafe {
            let ptr = lib.gcc_jit_context_new_array_type_u64(
                get_ptr(self),
                loc_ptr,
                types::get_ptr(&ty),
                num_elements,
            );
            types::from_ptr(ptr)
        })
    }

    #[track_caller]
    pub fn new_vector_type<'a>(&'a self, ty: types::Type<'a>, num_units: u64) -> types::Type<'a> {
        with_lib_handle(self, |lib| unsafe {
            let ptr = lib.gcc_jit_type_get_vector(types::get_ptr(&ty), num_units as _);
            types::from_ptr(ptr)
        })
    }

    /// Constructs a new struct type with the given name, optional source location,
    /// and a list of fields. The returned struct is concrete and new fields cannot
    /// be added to it.
    #[track_caller]
    pub fn new_struct_type<'a, S: AsRef<str>>(
        &'a self,
        loc: Option<Location<'a>>,
        name: S,
        fields: &[Field<'a>],
    ) -> Struct<'a> {
        let name_ref = name.as_ref();
        let loc_ptr = match loc {
            Some(loc) => unsafe { location::get_ptr(&loc) },
            None => ptr::null_mut(),
        };
        let num_fields = fields.len() as i32;
        with_lib_handle(self, |lib| {
            let mut fields_ptrs: Vec<_> = fields
                .iter()
                .map(|x| unsafe { field::get_ptr(x) })
                .collect();
            unsafe {
                let cname = CString::new(name_ref).unwrap();
                let ptr = lib.gcc_jit_context_new_struct_type(
                    get_ptr(self),
                    loc_ptr,
                    cname.as_ptr(),
                    num_fields,
                    fields_ptrs.as_mut_ptr(),
                );
                structs::from_ptr(ptr)
            }
        })
    }

    /// Constructs a new struct type whose fields are not known. Fields can
    /// be added to this struct later, but only once.
    #[track_caller]
    pub fn new_opaque_struct_type<'a, S: AsRef<str>>(
        &'a self,
        loc: Option<Location<'a>>,
        name: S,
    ) -> Struct<'a> {
        let name_ref = name.as_ref();
        let loc_ptr = match loc {
            Some(loc) => unsafe { location::get_ptr(&loc) },
            None => ptr::null_mut(),
        };
        with_lib_handle(self, |lib| unsafe {
            let cstr = CString::new(name_ref).unwrap();
            let ptr = lib.gcc_jit_context_new_opaque_struct(get_ptr(self), loc_ptr, cstr.as_ptr());
            structs::from_ptr(ptr)
        })
    }

    /// Creates a new union type from a set of fields.
    #[track_caller]
    pub fn new_union_type<'a, S: AsRef<str>>(
        &'a self,
        loc: Option<Location<'a>>,
        name: S,
        fields: &[Field<'a>],
    ) -> types::Type<'a> {
        let name_ref = name.as_ref();
        let loc_ptr = match loc {
            Some(loc) => unsafe { location::get_ptr(&loc) },
            None => ptr::null_mut(),
        };
        let num_fields = fields.len() as i32;
        with_lib_handle(self, |lib| {
            let mut fields_ptrs: Vec<_> = fields
                .iter()
                .map(|x| unsafe { field::get_ptr(x) })
                .collect();
            unsafe {
                let cname = CString::new(name_ref).unwrap();
                let ptr = lib.gcc_jit_context_new_union_type(
                    get_ptr(self),
                    loc_ptr,
                    cname.as_ptr(),
                    num_fields,
                    fields_ptrs.as_mut_ptr(),
                );
                types::from_ptr(ptr)
            }
        })
    }

    /// Creates a new function pointer type with the given return type
    /// parameter types, and an optional location. The last flag can
    /// make the function variadic, although Rust can't really handle
    /// the varargs calling convention.
    #[track_caller]
    pub fn new_function_pointer_type<'a>(
        &'a self,
        loc: Option<Location<'a>>,
        return_type: types::Type<'a>,
        param_types: &[types::Type<'a>],
        is_variadic: bool,
    ) -> types::Type<'a> {
        let loc_ptr = match loc {
            Some(loc) => unsafe { location::get_ptr(&loc) },
            None => ptr::null_mut(),
        };
        let num_types = param_types.len() as i32;
        with_lib_handle(self, |lib| {
            let mut types_ptrs: Vec<_> = param_types
                .iter()
                .map(|x| unsafe { types::get_ptr(x) })
                .collect();
            unsafe {
                let ptr = lib.gcc_jit_context_new_function_ptr_type(
                    get_ptr(self),
                    loc_ptr,
                    types::get_ptr(&return_type),
                    num_types,
                    types_ptrs.as_mut_ptr(),
                    is_variadic as i32,
                );
                types::from_ptr(ptr)
            }
        })
    }

    /// Creates a new function with the given function kind, return type, parameters, name,
    /// and whether or not the function is variadic.
    #[track_caller]
    pub fn new_function<'a, S: AsRef<str>>(
        &'a self,
        loc: Option<Location<'a>>,
        kind: FunctionType,
        return_ty: types::Type<'a>,
        params: &[Parameter<'a>],
        name: S,
        is_variadic: bool,
    ) -> Function<'a> {
        let name_ref = name.as_ref();
        let loc_ptr = match loc {
            Some(loc) => unsafe { location::get_ptr(&loc) },
            None => ptr::null_mut(),
        };
        let num_params = params.len() as i32;
        with_lib_handle(self, |lib| {
            let mut params_ptrs: Vec<_> = params
                .iter()
                .map(|x| unsafe { parameter::get_ptr(x) })
                .collect();
            unsafe {
                let cstr = CString::new(name_ref).unwrap();
                let ptr = lib.gcc_jit_context_new_function(
                    get_ptr(self),
                    loc_ptr,
                    mem::transmute::<FunctionType, gccjit_sys::gcc_jit_function_kind>(kind),
                    types::get_ptr(&return_ty),
                    cstr.as_ptr(),
                    num_params,
                    params_ptrs.as_mut_ptr(),
                    is_variadic as i32,
                );
                function::from_ptr(ptr)
            }
        })
    }

    /// Creates a new binary operation between two RValues and produces a new RValue.
    #[track_caller]
    pub fn new_binary_op<'a, L: ToRValue<'a>, R: ToRValue<'a>>(
        &'a self,
        loc: Option<Location<'a>>,
        op: BinaryOp,
        ty: types::Type<'a>,
        left: L,
        right: R,
    ) -> RValue<'a> {
        let left_rvalue = left.to_rvalue();
        let right_rvalue = right.to_rvalue();
        let loc_ptr = match loc {
            Some(loc) => unsafe { location::get_ptr(&loc) },
            None => ptr::null_mut(),
        };
        with_lib_handle(self, |lib| unsafe {
            let ptr = lib.gcc_jit_context_new_binary_op(
                get_ptr(self),
                loc_ptr,
                mem::transmute::<BinaryOp, gccjit_sys::gcc_jit_binary_op>(op),
                types::get_ptr(&ty),
                rvalue::get_ptr(&left_rvalue),
                rvalue::get_ptr(&right_rvalue),
            );
            rvalue::from_ptr(ptr)
        })
    }

    /// Creates a unary operation on one RValue and produces a result RValue.
    #[track_caller]
    pub fn new_unary_op<'a, T: ToRValue<'a>>(
        &'a self,
        loc: Option<Location<'a>>,
        op: UnaryOp,
        ty: types::Type<'a>,
        target: T,
    ) -> RValue<'a> {
        let rvalue = target.to_rvalue();
        let loc_ptr = match loc {
            Some(loc) => unsafe { location::get_ptr(&loc) },
            None => ptr::null_mut(),
        };
        with_lib_handle(self, |lib| unsafe {
            let ptr = lib.gcc_jit_context_new_unary_op(
                get_ptr(self),
                loc_ptr,
                mem::transmute::<UnaryOp, gccjit_sys::gcc_jit_unary_op>(op),
                types::get_ptr(&ty),
                rvalue::get_ptr(&rvalue),
            );
            rvalue::from_ptr(ptr)
        })
    }

    #[track_caller]
    pub fn new_comparison<'a, L: ToRValue<'a>, R: ToRValue<'a>>(
        &'a self,
        loc: Option<Location<'a>>,
        op: ComparisonOp,
        left: L,
        right: R,
    ) -> RValue<'a> {
        let left_rvalue = left.to_rvalue();
        let right_rvalue = right.to_rvalue();
        let loc_ptr = match loc {
            Some(loc) => unsafe { location::get_ptr(&loc) },
            None => ptr::null_mut(),
        };
        with_lib_handle(self, |lib| unsafe {
            let ptr = lib.gcc_jit_context_new_comparison(
                get_ptr(self),
                loc_ptr,
                mem::transmute::<ComparisonOp, gccjit_sys::gcc_jit_comparison>(op),
                rvalue::get_ptr(&left_rvalue),
                rvalue::get_ptr(&right_rvalue),
            );
            rvalue::from_ptr(ptr)
        })
    }

    /// Creates a function call to a function object with a given number of parameters.
    /// The RValue that is returned is the result of the function call.
    /// Note that due to the way that Rust's generics work, it is currently
    /// not possible to be generic over different types of arguments (RValues
    /// together with LValues and Parameters, for example), so in order to
    /// mix the types of the arguments it may be necessary to call to_rvalue()
    /// before calling this function.
    #[must_use]
    #[track_caller]
    pub fn new_call<'a>(
        &'a self,
        loc: Option<Location<'a>>,
        func: Function<'a>,
        args: &[RValue<'a>],
    ) -> RValue<'a> {
        let loc_ptr = match loc {
            Some(loc) => unsafe { location::get_ptr(&loc) },
            None => ptr::null_mut(),
        };
        let num_params = args.len() as i32;
        with_lib_handle(self, |lib| {
            let mut params_ptrs: Vec<_> =
                args.iter().map(|x| unsafe { rvalue::get_ptr(x) }).collect();
            unsafe {
                let ptr = lib.gcc_jit_context_new_call(
                    get_ptr(self),
                    loc_ptr,
                    function::get_ptr(&func),
                    num_params,
                    params_ptrs.as_mut_ptr(),
                );
                rvalue::from_ptr(ptr)
            }
        })
    }

    /// Creates an indirect function call that dereferences a function pointer and
    /// attempts to invoke it with the given arguments. The RValue that is returned
    /// is the result of the function call.
    #[track_caller]
    pub fn new_call_through_ptr<'a, F: ToRValue<'a>>(
        &'a self,
        loc: Option<Location<'a>>,
        fun_ptr: F,
        args: &[RValue<'a>],
    ) -> RValue<'a> {
        let fun_ptr_rvalue = fun_ptr.to_rvalue();
        let loc_ptr = match loc {
            Some(loc) => unsafe { location::get_ptr(&loc) },
            None => ptr::null_mut(),
        };
        let num_params = args.len() as i32;
        with_lib_handle(self, |lib| {
            let mut params_ptrs: Vec<_> = args
                .iter()
                .map(|x| x.to_rvalue())
                .map(|x| unsafe { rvalue::get_ptr(&x) })
                .collect();
            unsafe {
                let ptr = lib.gcc_jit_context_new_call_through_ptr(
                    get_ptr(self),
                    loc_ptr,
                    rvalue::get_ptr(&fun_ptr_rvalue),
                    num_params,
                    params_ptrs.as_mut_ptr(),
                );
                rvalue::from_ptr(ptr)
            }
        })
    }

    /// Cast an RValue to a specific type. I don't know what happens when the cast fails yet.
    #[track_caller]
    pub fn new_cast<'a, T: ToRValue<'a>>(
        &'a self,
        loc: Option<Location<'a>>,
        value: T,
        dest_type: types::Type<'a>,
    ) -> RValue<'a> {
        let rvalue = value.to_rvalue();
        let loc_ptr = match loc {
            Some(loc) => unsafe { location::get_ptr(&loc) },
            None => ptr::null_mut(),
        };
        with_lib_handle(self, |lib| unsafe {
            let ptr = lib.gcc_jit_context_new_cast(
                get_ptr(self),
                loc_ptr,
                rvalue::get_ptr(&rvalue),
                types::get_ptr(&dest_type),
            );
            rvalue::from_ptr(ptr)
        })
    }

    /// Bitcast an RValue to a specific type.
    #[track_caller]
    pub fn new_bitcast<'a, T: ToRValue<'a>>(
        &'a self,
        loc: Option<Location<'a>>,
        value: T,
        dest_type: types::Type<'a>,
    ) -> RValue<'a> {
        let rvalue = value.to_rvalue();
        let loc_ptr = match loc {
            Some(loc) => unsafe { location::get_ptr(&loc) },
            None => ptr::null_mut(),
        };
        with_lib_handle(self, |lib| unsafe {
            let ptr = lib.gcc_jit_context_new_bitcast(
                get_ptr(self),
                loc_ptr,
                rvalue::get_ptr(&rvalue),
                types::get_ptr(&dest_type),
            );
            rvalue::from_ptr(ptr)
        })
    }

    /// Read the next argument of a C-variadic function.
    ///
    /// Equivalent to the C `va_arg(*ap, arg_type)`.
    #[track_caller]
    pub fn new_va_arg<'a, T: ToRValue<'a>>(
        &'a self,
        loc: Option<Location<'a>>,
        ap: T,
        arg_type: types::Type<'a>,
    ) -> RValue<'a> {
        let ap = ap.to_rvalue();
        let loc_ptr = match loc {
            Some(loc) => unsafe { location::get_ptr(&loc) },
            None => ptr::null_mut(),
        };
        with_lib_handle(self, |lib| unsafe {
            let ptr = lib.gcc_jit_context_new_va_arg(
                get_ptr(self),
                loc_ptr,
                rvalue::get_ptr(&ap),
                types::get_ptr(&arg_type),
            );
            rvalue::from_ptr(ptr)
        })
    }

    /// Creates an LValue from an array pointer and an offset. The LValue can be the target
    /// of an assignment, or it can be converted into an RValue (i.e. loaded).
    #[track_caller]
    pub fn new_array_access<'a, A: ToRValue<'a>, I: ToRValue<'a>>(
        &'a self,
        loc: Option<Location<'a>>,
        array_ptr: A,
        index: I,
    ) -> LValue<'a> {
        let array_rvalue = array_ptr.to_rvalue();
        let idx_rvalue = index.to_rvalue();
        let loc_ptr = match loc {
            Some(loc) => unsafe { location::get_ptr(&loc) },
            None => ptr::null_mut(),
        };
        with_lib_handle(self, |lib| unsafe {
            let ptr = lib.gcc_jit_context_new_array_access(
                get_ptr(self),
                loc_ptr,
                rvalue::get_ptr(&array_rvalue),
                rvalue::get_ptr(&idx_rvalue),
            );
            lvalue::from_ptr(ptr)
        })
    }

    /// Creates a new RValue from a given long value.
    ///
    /// On targets where the C type `long` is 32-bit wide (e.g. Windows), a value that doesn't fit
    /// in a `long` is built from two halves when `ty` needs all of its bits. GCC folds the result
    /// (except for an inexact conversion to a float with `-frounding-math`), but libgccjit doesn't
    /// consider it a constant, so it is rejected by [`Context::new_case`].
    #[track_caller]
    pub fn new_rvalue_from_long<'a>(&'a self, ty: types::Type<'a>, value: i64) -> RValue<'a> {
        let long_value = value as c_long;
        let long_size = mem::size_of::<c_long>();
        // An integer type that is not wider than a `long` only keeps the low bits anyway. So does
        // `bool`, while a cast to `bool` would compare the value with 0.
        // `size_t` is checked separately because libgccjit reports a size of 8 for it on i386. Do
        // not use `is_compatible_with` for that: it compares the reported sizes.
        let can_use_long = i128::from(long_value) == i128::from(value)
            || ty.is_bool()
            || (ty.is_integral() && ty.get_size() as usize <= long_size)
            || (mem::size_of::<usize>() <= long_size
                && ty.unqualified() == self.new_type::<usize>());
        if can_use_long {
            self.new_rvalue_from_c_long(ty, long_value)
        } else {
            self.new_rvalue_from_long_halves(ty, value)
        }
    }

    #[track_caller]
    fn new_rvalue_from_c_long<'a>(&'a self, ty: types::Type<'a>, value: c_long) -> RValue<'a> {
        with_lib_handle(self, |lib| unsafe {
            let ptr =
                lib.gcc_jit_context_new_rvalue_from_long(get_ptr(self), types::get_ptr(&ty), value);
            rvalue::from_ptr(ptr)
        })
    }

    /// Computes `(ty) (i64) (((u64) high << 32) | (u64) low)`, where each half fits in a `c_long`.
    #[track_caller]
    fn new_rvalue_from_long_halves<'a>(&'a self, ty: types::Type<'a>, value: i64) -> RValue<'a> {
        let u32_type = self.new_type::<u32>();
        let u64_type = self.new_type::<u64>();
        // The halves are created as `u32` so that they get zero-extended to `u64`, even if they
        // are negative as a 32-bit `c_long`.
        let half = |bits: i64| {
            let half = self.new_rvalue_from_c_long(u32_type, bits as c_long);
            self.new_cast(None, half, u64_type)
        };
        let shift = self.new_rvalue_from_c_long(u64_type, 32);
        let high = self.new_binary_op(None, BinaryOp::LShift, u64_type, half(value >> 32), shift);
        let bits = self.new_binary_op(None, BinaryOp::BitwiseOr, u64_type, high, half(value));
        // Go through `i64` so that the conversion to a float or to a 128-bit integer is signed.
        let signed = self.new_cast(None, bits, self.new_type::<i64>());
        self.new_cast(None, signed, ty)
    }

    #[track_caller]
    pub fn new_rvalue_from_vector<'a>(
        &'a self,
        loc: Option<Location<'a>>,
        vec_type: types::Type<'a>,
        elements: &[RValue<'a>],
    ) -> RValue<'a> {
        with_lib_handle(self, |lib| unsafe {
            let loc_ptr = match loc {
                Some(loc) => location::get_ptr(&loc),
                None => ptr::null_mut(),
            };
            let ptr = lib.gcc_jit_context_new_rvalue_from_vector(
                get_ptr(self),
                loc_ptr,
                types::get_ptr(&vec_type),
                elements.len() as _,
                elements.as_ptr() as *mut *mut _,
            );
            rvalue::from_ptr(ptr)
        })
    }

    /// Creates a constant array of type `array_type` initialized with `bytes`. The element type
    /// of `array_type` must be a 1-byte integer type, and its number of elements must be
    /// `bytes.len()`.
    ///
    /// The bytes can contain NULs and don't need to be NUL-terminated. Unlike an array
    /// constructor of integer constants, the bytes are emitted as a string (`.ascii`/`.string`).
    #[cfg(feature = "master")]
    #[track_caller]
    pub fn new_array_from_bytes<'a>(
        &'a self,
        loc: Option<Location<'a>>,
        array_type: types::Type<'a>,
        bytes: &[u8],
    ) -> RValue<'a> {
        with_lib_handle(self, |lib| unsafe {
            let loc_ptr = match loc {
                Some(loc) => location::get_ptr(&loc),
                None => ptr::null_mut(),
            };
            let ptr = lib.gcc_jit_context_new_array_from_bytes(
                get_ptr(self),
                loc_ptr,
                types::get_ptr(&array_type),
                bytes.as_ptr() as *const _,
                bytes.len() as _,
            );
            rvalue::from_ptr(ptr)
        })
    }

    #[cfg(feature = "master")]
    #[track_caller]
    pub fn new_rvalue_vector_perm<'a>(
        &'a self,
        loc: Option<Location<'a>>,
        elements1: RValue<'a>,
        elements2: RValue<'a>,
        mask: RValue<'a>,
    ) -> RValue<'a> {
        with_lib_handle(self, |lib| unsafe {
            let loc_ptr = match loc {
                Some(loc) => location::get_ptr(&loc),
                None => ptr::null_mut(),
            };
            let ptr = lib.gcc_jit_context_new_rvalue_vector_perm(
                get_ptr(self),
                loc_ptr,
                rvalue::get_ptr(&elements1),
                rvalue::get_ptr(&elements2),
                rvalue::get_ptr(&mask),
            );
            rvalue::from_ptr(ptr)
        })
    }

    //pub fn gcc_jit_context_new_union_constructor(ctxt: *mut gcc_jit_context, loc: *mut gcc_jit_location, typ: *mut gcc_jit_type, field: *mut gcc_jit_field, value: *mut gcc_jit_rvalue) -> *mut gcc_jit_rvalue;

    #[track_caller]
    pub fn new_struct_constructor<'a>(
        &'a self,
        loc: Option<Location<'a>>,
        struct_type: types::Type<'a>,
        fields: Option<&[Field<'a>]>,
        values: &[RValue<'a>],
    ) -> RValue<'a> {
        with_lib_handle(self, |lib| unsafe {
            let loc_ptr = match loc {
                Some(loc) => location::get_ptr(&loc),
                None => ptr::null_mut(),
            };
            let fields_ptr = match fields {
                Some(fields) => fields.as_ptr(),
                None => ptr::null_mut(),
            };

            let ptr = lib.gcc_jit_context_new_struct_constructor(
                get_ptr(self),
                loc_ptr,
                types::get_ptr(&struct_type),
                values.len() as _,
                fields_ptr as *mut *mut _,
                values.as_ptr() as *mut *mut _,
            );
            rvalue::from_ptr(ptr)
        })
    }

    #[track_caller]
    pub fn new_array_constructor<'a>(
        &'a self,
        loc: Option<Location<'a>>,
        array_type: types::Type<'a>,
        elements: &[RValue<'a>],
    ) -> RValue<'a> {
        with_lib_handle(self, |lib| unsafe {
            let loc_ptr = match loc {
                Some(loc) => location::get_ptr(&loc),
                None => ptr::null_mut(),
            };
            let ptr = lib.gcc_jit_context_new_array_constructor(
                get_ptr(self),
                loc_ptr,
                types::get_ptr(&array_type),
                elements.len() as _,
                elements.as_ptr() as *mut *mut _,
            );
            rvalue::from_ptr(ptr)
        })
    }

    #[cfg(feature = "master")]
    #[track_caller]
    pub fn new_vector_access<'a>(
        &'a self,
        loc: Option<Location<'a>>,
        vector: RValue<'a>,
        index: RValue<'a>,
    ) -> LValue<'a> {
        with_lib_handle(self, |lib| unsafe {
            let loc_ptr = match loc {
                Some(loc) => location::get_ptr(&loc),
                None => ptr::null_mut(),
            };

            let ptr = lib.gcc_jit_context_new_vector_access(
                get_ptr(self),
                loc_ptr,
                rvalue::get_ptr(&vector),
                rvalue::get_ptr(&index),
            );
            lvalue::from_ptr(ptr)
        })
    }

    #[cfg(feature = "master")]
    #[track_caller]
    pub fn convert_vector<'a>(
        &'a self,
        loc: Option<Location<'a>>,
        vector: RValue<'a>,
        type_: Type<'a>,
    ) -> RValue<'a> {
        with_lib_handle(self, |lib| unsafe {
            let loc_ptr = match loc {
                Some(loc) => location::get_ptr(&loc),
                None => ptr::null_mut(),
            };
            let ptr = lib.gcc_jit_context_convert_vector(
                get_ptr(self),
                loc_ptr,
                rvalue::get_ptr(&vector),
                types::get_ptr(&type_),
            );
            rvalue::from_ptr(ptr)
        })
    }

    /// Creates a new RValue from a given int value.
    #[track_caller]
    pub fn new_rvalue_from_int<'a>(&'a self, ty: types::Type<'a>, value: i32) -> RValue<'a> {
        with_lib_handle(self, |lib| unsafe {
            let ptr =
                lib.gcc_jit_context_new_rvalue_from_int(get_ptr(self), types::get_ptr(&ty), value);
            rvalue::from_ptr(ptr)
        })
    }

    /// Creates a new RValue from a given double value.
    #[track_caller]
    pub fn new_rvalue_from_double<'a>(&'a self, ty: types::Type<'a>, value: f64) -> RValue<'a> {
        with_lib_handle(self, |lib| unsafe {
            let ptr = lib.gcc_jit_context_new_rvalue_from_double(
                get_ptr(self),
                types::get_ptr(&ty),
                value,
            );
            rvalue::from_ptr(ptr)
        })
    }

    /// Creates a zero element for a given type.
    #[track_caller]
    pub fn new_rvalue_zero<'a>(&'a self, ty: types::Type<'a>) -> RValue<'a> {
        with_lib_handle(self, |lib| unsafe {
            let ptr = lib.gcc_jit_context_zero(get_ptr(self), types::get_ptr(&ty));
            rvalue::from_ptr(ptr)
        })
    }

    /// Creates a one element for a given type.
    #[track_caller]
    pub fn new_rvalue_one<'a>(&'a self, ty: types::Type<'a>) -> RValue<'a> {
        with_lib_handle(self, |lib| unsafe {
            let ptr = lib.gcc_jit_context_one(get_ptr(self), types::get_ptr(&ty));
            rvalue::from_ptr(ptr)
        })
    }

    /// Creates an RValue for a raw pointer. This function
    /// requires that the lifetime of the pointer be greater
    /// than that of the jitted program.
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    #[track_caller]
    pub fn new_rvalue_from_ptr<'a>(&'a self, ty: types::Type<'a>, value: *mut ()) -> RValue<'a> {
        with_lib_handle(self, |lib| unsafe {
            let ptr = lib.gcc_jit_context_new_rvalue_from_ptr(
                get_ptr(self),
                types::get_ptr(&ty),
                mem::transmute::<*mut (), *mut c_void>(value),
            );
            rvalue::from_ptr(ptr)
        })
    }

    /// Creates a null RValue.
    #[track_caller]
    pub fn new_null<'a>(&'a self, ty: types::Type<'a>) -> RValue<'a> {
        with_lib_handle(self, |lib| unsafe {
            let ptr = lib.gcc_jit_context_null(get_ptr(self), types::get_ptr(&ty));
            rvalue::from_ptr(ptr)
        })
    }

    /// Creates a string literal RValue.
    #[track_caller]
    pub fn new_string_literal<'a, S: AsRef<str>>(&'a self, value: S) -> RValue<'a> {
        with_lib_handle(self, |lib| unsafe {
            let cstr = CString::new(value.as_ref()).unwrap();
            let ptr = lib.gcc_jit_context_new_string_literal(get_ptr(self), cstr.as_ptr());
            rvalue::from_ptr(ptr)
        })
    }

    #[cfg(feature = "master")]
    /// Creates a new RValue from a sizeof(type).
    #[track_caller]
    pub fn new_sizeof<'a>(&'a self, ty: types::Type<'a>) -> RValue<'a> {
        with_lib_handle(self, |lib| unsafe {
            let ptr = lib.gcc_jit_context_new_sizeof(get_ptr(self), types::get_ptr(&ty));
            rvalue::from_ptr(ptr)
        })
    }

    #[cfg(feature = "master")]
    #[track_caller]
    pub fn get_error_count<'a>(&'a self) -> i32 {
        with_lib_without_error_check(|lib| unsafe {
            lib.gcc_jit_context_get_error_count(get_ptr(self))
        })
    }

    #[cfg(feature = "master")]
    /// Creates a new RValue from a _Alignof(type).
    #[track_caller]
    pub fn new_alignof<'a>(&'a self, ty: types::Type<'a>) -> RValue<'a> {
        with_lib_handle(self, |lib| unsafe {
            let ptr = lib.gcc_jit_context_new_alignof(get_ptr(self), types::get_ptr(&ty));
            rvalue::from_ptr(ptr)
        })
    }

    /// Dumps a small C file to the path that can be used to reproduce a series
    /// of API calls. You should only ever need to call this if you are debugging
    /// an issue in gccjit itself or this library.
    pub fn dump_reproducer_to_file<S: AsRef<str>>(&self, path: S) {
        with_lib(self, |lib| unsafe {
            let path_ref = path.as_ref();
            let cstr = CString::new(path_ref).unwrap();
            lib.gcc_jit_context_dump_reproducer_to_file(get_ptr(self), cstr.as_ptr());
        })
    }

    pub fn dump_to_file<S: AsRef<str>>(&self, path: S, update_locations: bool) {
        with_lib(self, |lib| unsafe {
            let path_ref = path.as_ref();
            let cstr = CString::new(path_ref).unwrap();
            lib.gcc_jit_context_dump_to_file(
                get_ptr(self),
                cstr.as_ptr(),
                update_locations as c_int,
            );
        })
    }

    /// Creates a new parameter with a given type, name, and location.
    #[track_caller]
    pub fn new_parameter<'a, S: AsRef<str>>(
        &'a self,
        loc: Option<Location<'a>>,
        ty: types::Type<'a>,
        name: S,
    ) -> Parameter<'a> {
        let name_ref = name.as_ref();
        let loc_ptr = match loc {
            Some(loc) => unsafe { location::get_ptr(&loc) },
            None => ptr::null_mut(),
        };
        with_lib_handle(self, |lib| unsafe {
            let cstr = CString::new(name_ref).unwrap();
            let ptr = lib.gcc_jit_context_new_param(
                get_ptr(self),
                loc_ptr,
                types::get_ptr(&ty),
                cstr.as_ptr(),
            );
            parameter::from_ptr(ptr)
        })
    }

    /// Get a builtin function from gcc. It's not clear what functions are
    /// builtin and you'll likely need to consult the GCC internal docs
    /// for a full list.
    #[track_caller]
    pub fn get_builtin_function<'a, S: AsRef<str>>(&'a self, name: S) -> Function<'a> {
        let name_ref = name.as_ref();
        with_lib_handle(self, |lib| unsafe {
            let cstr = CString::new(name_ref).unwrap();
            let ptr = lib.gcc_jit_context_get_builtin_function(get_ptr(self), cstr.as_ptr());
            function::from_ptr(ptr)
        })
    }

    #[cfg(feature = "master")]
    /// Get a target-dependant builtin function from gcc. It's not clear what functions are
    /// builtin and you'll likely need to consult the GCC internal docs
    /// for a full list.
    #[track_caller]
    pub fn get_target_builtin_function<'a, S: AsRef<str>>(&'a self, name: S) -> Function<'a> {
        let name_ref = name.as_ref();
        with_lib_handle(self, |lib| unsafe {
            let cstr = CString::new(name_ref).unwrap();
            let ptr = lib.gcc_jit_context_get_target_builtin_function(get_ptr(self), cstr.as_ptr());
            function::from_ptr(ptr)
        })
    }

    pub fn get_first_error(&self) -> Result<Option<&'ctx str>, Utf8Error> {
        with_lib_without_error_check(|lib| unsafe {
            let str = lib.gcc_jit_context_get_first_error(get_ptr(self));
            if str.is_null() {
                Ok(None)
            } else {
                Ok(Some(CStr::from_ptr(str).to_str()?))
            }
        })
    }

    pub fn get_last_error(&self) -> Result<Option<&'ctx str>, Utf8Error> {
        with_lib_without_error_check(|lib| unsafe {
            let str = lib.gcc_jit_context_get_last_error(get_ptr(self));
            if str.is_null() {
                Ok(None)
            } else {
                Ok(Some(CStr::from_ptr(str).to_str()?))
            }
        })
    }

    // TODO: use the logfile argument.
    pub fn set_logfile<S: AsRef<str>>(&self, _logfile: S) {
        use std::os::raw::c_void;

        extern "C" {
            static stderr: *mut c_void;
        }

        with_lib(self, |lib| unsafe {
            lib.gcc_jit_context_set_logfile(get_ptr(self), stderr as *mut _, 0, 0);
        })
    }

    pub fn add_top_level_asm(&self, loc: Option<Location<'ctx>>, asm_stmts: &str) {
        let asm_stmts = CString::new(asm_stmts).unwrap();
        let loc_ptr = match loc {
            Some(loc) => unsafe { location::get_ptr(&loc) },
            None => ptr::null_mut(),
        };
        with_lib(self, |lib| unsafe {
            lib.gcc_jit_context_add_top_level_asm(get_ptr(self), loc_ptr, asm_stmts.as_ptr());
        });
    }

    #[cfg(feature = "master")]
    pub fn set_filename(&self, filename: &str) {
        let c_str = CString::new(filename).unwrap();
        with_lib(self, |lib| unsafe {
            lib.gcc_jit_context_set_filename(get_ptr(self), c_str.as_ptr());
        })
    }
}

impl<'ctx> Drop for Context<'ctx> {
    fn drop(&mut self) {
        with_lib_without_error_check(|lib| unsafe {
            lib.gcc_jit_context_release(get_ptr(self));
        })
    }
}

#[doc(hidden)]
pub unsafe fn get_ptr<'ctx>(ctx: &'ctx Context<'ctx>) -> *mut gccjit_sys::gcc_jit_context {
    ctx.ptr.as_ptr()
}

pub unsafe fn from_ptr<'ctx>(ptr: *mut gccjit_sys::gcc_jit_context) -> Option<Context<'ctx>> {
    Some(Context {
        marker: PhantomData,
        ptr: NonNull::new(ptr)?,
    })
}

#[derive(Clone, Copy)]
pub enum CType {
    Bool,
    Char,
    UChar,
    SChar,
    Short,
    UShort,
    Int,
    UInt,
    Long,
    ULong,
    LongLong,
    ULongLong,
    SizeT,
    Int8t,
    Int16t,
    Int32t,
    Int64t,
    Int128t,
    UInt8t,
    UInt16t,
    UInt32t,
    UInt64t,
    UInt128t,
    ConstCharPtr,
    BFloat16,
    Float16,
    Float32,
    Float64,
    Float128,
    VaList,
}

impl CType {
    pub(crate) fn to_sys(self) -> gccjit_sys::gcc_jit_types {
        use self::CType::*;
        use gccjit_sys::gcc_jit_types::*;

        match self {
            Bool => GCC_JIT_TYPE_BOOL,
            Char => GCC_JIT_TYPE_CHAR,
            UChar => GCC_JIT_TYPE_UNSIGNED_CHAR,
            SChar => GCC_JIT_TYPE_SIGNED_CHAR,
            Short => GCC_JIT_TYPE_SHORT,
            UShort => GCC_JIT_TYPE_UNSIGNED_SHORT,
            Int => GCC_JIT_TYPE_INT,
            UInt => GCC_JIT_TYPE_UNSIGNED_INT,
            Long => GCC_JIT_TYPE_LONG,
            ULong => GCC_JIT_TYPE_UNSIGNED_LONG,
            LongLong => GCC_JIT_TYPE_LONG_LONG,
            ULongLong => GCC_JIT_TYPE_UNSIGNED_LONG_LONG,
            SizeT => GCC_JIT_TYPE_SIZE_T,
            Int8t => GCC_JIT_TYPE_INT8_T,
            Int16t => GCC_JIT_TYPE_INT16_T,
            Int32t => GCC_JIT_TYPE_INT32_T,
            Int64t => GCC_JIT_TYPE_INT64_T,
            Int128t => GCC_JIT_TYPE_INT128_T,
            UInt8t => GCC_JIT_TYPE_UINT8_T,
            UInt16t => GCC_JIT_TYPE_UINT16_T,
            UInt32t => GCC_JIT_TYPE_UINT32_T,
            UInt64t => GCC_JIT_TYPE_UINT64_T,
            UInt128t => GCC_JIT_TYPE_UINT128_T,
            ConstCharPtr => GCC_JIT_TYPE_CONST_CHAR_PTR,
            BFloat16 => GCC_JIT_TYPE_BFLOAT16,
            Float16 => GCC_JIT_TYPE_FLOAT16,
            Float32 => GCC_JIT_TYPE_FLOAT32,
            Float64 => GCC_JIT_TYPE_FLOAT64,
            Float128 => GCC_JIT_TYPE_FLOAT128,
            VaList => GCC_JIT_TYPE_VA_LIST,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;

    #[test]
    fn create_context() {
        let _ctx = Context::default();
    }

    #[test]
    fn create_child_context() {
        let ctx = Context::default();
        let _child = ctx.new_child_context();
    }

    #[test]
    fn create_location() {
        let ctx = Context::default();
        let _location = ctx.new_location("hello.rs", 1, 32);
    }

    #[test]
    fn create_type() {
        let ctx = Context::default();
        let _int_type = ctx.new_type::<i32>();
    }

    #[test]
    fn create_field() {
        let ctx = Context::default();
        let int_type = ctx.new_type::<i32>();
        let _int_field = ctx.new_field(None, int_type, "x");
    }

    #[cfg(feature = "operators")]
    #[test]
    fn basic_function() {
        use std::mem;

        let context = Context::default();
        let int_ty = context.new_type::<i32>();
        let parameter = context.new_parameter(None, int_ty, "x");
        let fun = context.new_function(
            None,
            FunctionType::Exported,
            int_ty,
            &[parameter],
            "square",
            false,
        );
        let block = fun.new_block("main_block");
        let parm = fun.get_param(0).to_rvalue();
        let square = parm * parm;
        block.end_with_return(None, square);

        let result = context.compile().expect("failed to get compile code");
        unsafe {
            let func_ptr = result
                .get_function("square")
                .expect("failed to get `square` function");
            let func: extern "C" fn(i32) -> i32 = mem::transmute(func_ptr);
            assert_eq!(func(4), 16);
            assert_eq!(func(9), 81);
            assert_eq!(func(-2), 4);
        }
    }

    type NewRValue = for<'a> fn(&'a Context<'static>, Type<'a>, i64) -> RValue<'a>;

    fn eval_longs<T: Typeable>(new_rvalue: NewRValue, values: &[i64]) -> Vec<T> {
        eval_longs_as(new_rvalue, values, |context| context.new_type::<T>())
    }

    /// Compiles a function returning each of the values, converted to the type returned by
    /// `get_type`, which must correspond to `T`.
    fn eval_longs_as<T>(
        new_rvalue: NewRValue,
        values: &[i64],
        get_type: for<'a> fn(&'a Context<'static>) -> Type<'a>,
    ) -> Vec<T> {
        let context = Context::default();
        let ty = get_type(&context);
        for (i, &value) in values.iter().enumerate() {
            let name = format!("get_{i}");
            let func = context.new_function(None, FunctionType::Exported, ty, &[], name, false);
            let block = func.new_block("entry");
            block.end_with_return(None, new_rvalue(&context, ty, value));
        }
        let result = context.compile().expect("failed to compile code");
        (0..values.len())
            .map(|i| unsafe {
                let func_ptr = result
                    .get_function(format!("get_{i}"))
                    .expect("failed to get function");
                let func: extern "C" fn() -> T = std::mem::transmute(func_ptr);
                func()
            })
            .collect()
    }

    const LONGS: [i64; 14] = [
        0,
        1,
        -1,
        i32::MAX as i64,
        i32::MIN as i64,
        0x8000_0000,
        0xFFFF_FFFF,
        0x1_0000_0000,
        0x1_0000_0001,
        -0x8000_0001,
        0x0123_4567_89AB_CDEF,
        // Rounded differently when converted to `f32` through `f64`.
        (1 << 53) + (1 << 29) + 1,
        i64::MAX,
        i64::MIN,
    ];

    #[test]
    fn rvalue_from_long() {
        // The second function is only used by the first one when `c_long` is 32-bit wide: test it
        // directly so that it is covered on every target.
        for new_rvalue in [
            Context::new_rvalue_from_long,
            Context::new_rvalue_from_long_halves,
        ] {
            assert_eq!(eval_longs::<i64>(new_rvalue, &LONGS), LONGS);
            assert_eq!(
                eval_longs::<u64>(new_rvalue, &LONGS),
                LONGS.map(|value| value as u64)
            );
            assert_eq!(
                eval_longs::<i32>(new_rvalue, &LONGS),
                LONGS.map(|value| value as i32)
            );
            assert_eq!(
                eval_longs::<f64>(new_rvalue, &LONGS),
                LONGS.map(|value| value as f64)
            );
            assert_eq!(
                eval_longs::<f32>(new_rvalue, &LONGS),
                LONGS.map(|value| value as f32)
            );
            assert_eq!(
                eval_longs::<usize>(new_rvalue, &LONGS),
                LONGS.map(|value| value as usize)
            );
            #[cfg(all(target_pointer_width = "64", not(windows)))]
            {
                assert_eq!(
                    eval_longs_as::<i128>(new_rvalue, &LONGS, |context| context
                        .new_c_type(CType::Int128t)),
                    LONGS.map(|value| value as i128)
                );
                assert_eq!(
                    eval_longs_as::<u128>(new_rvalue, &LONGS, |context| context
                        .new_c_type(CType::UInt128t)),
                    LONGS.map(|value| value as u128)
                );
            }
        }
        // Only the lowest bit is kept, which is not the case when casting to `bool`.
        assert_eq!(
            eval_longs::<bool>(Context::new_rvalue_from_long, &LONGS),
            LONGS.map(|value| value & 1 != 0)
        );
    }

    #[test]
    fn rvalue_from_long_usize_case() {
        // Otherwise, the value is not a constant for libgccjit.
        if std::mem::size_of::<usize>() > std::mem::size_of::<std::os::raw::c_long>() {
            return;
        }
        let context = Context::default();
        let ty = context.new_type::<usize>();
        let param = context.new_parameter(None, ty, "value");
        let func =
            context.new_function(None, FunctionType::Exported, ty, &[param], "is_max", false);
        let entry = func.new_block("entry");
        let matched = func.new_block("matched");
        let default = func.new_block("default");
        let label = context.new_rvalue_from_long(ty, 0xFFFF_FFFF);
        let case = context.new_case(label, label, matched);
        entry.end_with_switch(None, func.get_param(0), default, &[case]);
        matched.end_with_return(None, context.new_rvalue_one(ty));
        default.end_with_return(None, context.new_rvalue_zero(ty));

        let result = context.compile().expect("failed to compile code");
        let func_ptr = result
            .get_function("is_max")
            .expect("failed to get function");
        let is_max: extern "C" fn(usize) -> usize = unsafe { std::mem::transmute(func_ptr) };
        assert_eq!(is_max(0xFFFF_FFFF), 1);
        assert_eq!(is_max(0x7FFF_FFFF), 0);
    }

    #[test]
    fn rvalue_from_long_is_folded_in_global_initializer() {
        const VALUE: i64 = 0x0123_4567_89AB_CDEF;
        let context = Context::default();
        let ty = context.new_type::<i64>();
        for (name, rvalue) in [
            ("direct", context.new_rvalue_from_long(ty, VALUE)),
            ("halves", context.new_rvalue_from_long_halves(ty, VALUE)),
        ] {
            context
                .new_global(None, GlobalKind::Exported, ty, name)
                .global_set_initializer_rvalue(rvalue);
        }
        let result = context.compile().expect("failed to compile code");
        for name in ["direct", "halves"] {
            let global = result.get_global(name).expect("failed to get global");
            assert_eq!(unsafe { *(global.as_ptr() as *const i64) }, VALUE);
        }
    }

    /* Uncomment these tests periodically to remind yourself of
     * 1) why rust is awesome and 2) make sure that you've set up
     * lifetimes correctly so that these invariant violations are
     * caught at compile time.
    #[test]
    fn invalid_type_lifetime() {
        panic!("this shouldn't compile!");
        let ty = {
            let ctx = Context::default();
            ctx.new_type::<i32>()
        };
    }

    #[test]
    fn create_incorrect_child_context() {
        let child = {
            let mut ctx = Context::default();
            ctx.new_child_context()
        };
    }*/
}
