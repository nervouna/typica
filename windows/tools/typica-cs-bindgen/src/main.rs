use std::collections::{BTreeSet, HashMap};
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::process;

use camino::Utf8PathBuf;
use uniffi_bindgen::pipeline::general::{
    self, Callable, Enum, FfiDefinition, FfiFunction, FfiType, Function, Interface, Namespace,
    Record, Type, TypeDefinition, TypeNode,
};
use uniffi_bindgen::{BindgenLoader, BindgenPaths, GlobalConfig};

fn to_pascal_case(raw: &str) -> String {
    let mut out = String::new();
    for part in raw.split('_').filter(|p| !p.is_empty()) {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    if out.is_empty() {
        "Value".to_string()
    } else {
        out
    }
}

fn to_camel_case(raw: &str) -> String {
    let pascal = to_pascal_case(raw);
    let mut chars = pascal.chars();
    let base = match chars.next() {
        Some(first) => {
            let mut s = String::new();
            s.extend(first.to_lowercase());
            s.push_str(chars.as_str());
            s
        }
        None => "value".to_string(),
    };
    match base.as_str() {
        "abstract" | "as" | "base" | "bool" | "break" | "byte" | "case" | "catch" | "char"
        | "checked" | "class" | "const" | "continue" | "decimal" | "default" | "delegate"
        | "do" | "double" | "else" | "enum" | "event" | "explicit" | "extern" | "false"
        | "finally" | "fixed" | "float" | "for" | "foreach" | "goto" | "if" | "implicit" | "in"
        | "int" | "interface" | "internal" | "is" | "lock" | "long" | "namespace" | "new"
        | "null" | "object" | "operator" | "out" | "override" | "params" | "private"
        | "protected" | "public" | "readonly" | "ref" | "return" | "sbyte" | "sealed" | "short"
        | "sizeof" | "stackalloc" | "static" | "string" | "struct" | "switch" | "this"
        | "throw" | "true" | "try" | "typeof" | "uint" | "ulong" | "unchecked" | "unsafe"
        | "ushort" | "using" | "virtual" | "void" | "volatile" | "while" => {
            format!("@{base}")
        }
        _ => base,
    }
}

fn cs_type(ty: &Type) -> String {
    match ty {
        Type::UInt8 => "byte".to_string(),
        Type::Int8 => "sbyte".to_string(),
        Type::UInt16 => "ushort".to_string(),
        Type::Int16 => "short".to_string(),
        Type::UInt32 => "uint".to_string(),
        Type::Int32 => "int".to_string(),
        Type::UInt64 => "ulong".to_string(),
        Type::Int64 => "long".to_string(),
        Type::Float32 => "float".to_string(),
        Type::Float64 => "double".to_string(),
        Type::Boolean => "bool".to_string(),
        Type::String => "string".to_string(),
        Type::Bytes => "byte[]".to_string(),
        Type::Optional { inner_type } => format!("{}?", cs_type(inner_type)),
        Type::Sequence { inner_type } => format!("IReadOnlyList<{}>", cs_type(inner_type)),
        Type::Map {
            key_type,
            value_type,
        } => format!(
            "IReadOnlyDictionary<{}, {}>",
            cs_type(key_type),
            cs_type(value_type)
        ),
        Type::Interface { name, .. } | Type::Record { name, .. } | Type::Enum { name, .. } => {
            name.clone()
        }
        Type::Box { inner_type } => cs_type(inner_type),
        other => panic!("unsupported type for C# codegen: {other:?}"),
    }
}

fn cs_ffi_type(ty: &FfiType) -> String {
    match ty {
        FfiType::UInt8 => "byte".to_string(),
        FfiType::Int8 => "sbyte".to_string(),
        FfiType::UInt16 => "ushort".to_string(),
        FfiType::Int16 => "short".to_string(),
        FfiType::UInt32 => "uint".to_string(),
        FfiType::Int32 => "int".to_string(),
        FfiType::UInt64 => "ulong".to_string(),
        FfiType::Int64 => "long".to_string(),
        FfiType::Float32 => "float".to_string(),
        FfiType::Float64 => "double".to_string(),
        FfiType::RustBuffer(_) => "RustBuffer".to_string(),
        FfiType::ForeignBytes => "ForeignBytes".to_string(),
        FfiType::Handle(_) => "ulong".to_string(),
        FfiType::RustCallStatus => "RustCallStatus".to_string(),
        FfiType::VoidPointer => "IntPtr".to_string(),
        other => panic!("unsupported FfiType for C# codegen: {other:?}"),
    }
}

fn converter_name(node: &TypeNode) -> String {
    format!("FfiConverter{}", node.canonical_name)
}

fn is_error_type(ns: &Namespace, ty: &Type) -> bool {
    match ty {
        Type::Enum { name, .. } => ns.type_definitions.iter().any(|td| {
            matches!(
                td,
                TypeDefinition::Enum(e) if &e.name == name && matches!(e.shape, uniffi_bindgen::pipeline::initial::EnumShape::Error { .. })
            )
        }),
        _ => false,
    }
}

fn cs_exception_class(name: &str) -> String {
    if let Some(stem) = name.strip_suffix("Error") {
        format!("{stem}Exception")
    } else if name.ends_with("Exception") {
        name.to_string()
    } else {
        format!("{name}Exception")
    }
}

fn is_nullable_value_or_ref_nonnull(ns: &Namespace, ty: &Type) -> bool {
    match ty {
        Type::String
        | Type::Bytes
        | Type::Sequence { .. }
        | Type::Map { .. }
        | Type::Interface { .. }
        | Type::Record { .. } => true,
        Type::Enum { name, .. } => !ns
            .type_definitions
            .iter()
            .any(|d| matches!(d, TypeDefinition::Enum(e) if &e.name == name && e.is_flat)),
        Type::Box { inner_type } => is_nullable_value_or_ref_nonnull(ns, inner_type),
        _ => false,
    }
}

fn safe_member_name(enclosing_name: &str, raw_field: &str) -> String {
    let candidate = to_pascal_case(raw_field);
    if candidate == enclosing_name {
        "Value".to_string()
    } else {
        candidate
    }
}

fn cs_public_type(ns: &Namespace, ty: &Type) -> String {
    if is_error_type(ns, ty)
        && let Type::Enum { name, .. } = ty
    {
        return cs_exception_class(name);
    }
    cs_type(ty)
}

fn emit_header(out: &mut String) {
    out.push_str(
        r#"#nullable enable
using System;
using System.Buffers.Binary;
using System.Collections.Generic;
using System.IO;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Text;

namespace Typica.Core.Ffi
{
    internal sealed class TypicaFfiInternalException : Exception
    {
        public TypicaFfiInternalException(string message) : base(message) { }
    }

    [StructLayout(LayoutKind.Sequential)]
    internal struct RustBuffer
    {
        public ulong Capacity;
        public ulong Len;
        public IntPtr Data;
    }

    [StructLayout(LayoutKind.Sequential)]
    internal struct ForeignBytes
    {
        public int Len;
        public IntPtr Data;
    }

    [StructLayout(LayoutKind.Sequential)]
    internal struct RustCallStatus
    {
        public sbyte Code;
        public RustBuffer ErrorBuf;
    }

    internal sealed class RustBufferStream
    {
        private readonly byte[] _bytes;
        private int _offset;

        public RustBufferStream(byte[] bytes)
        {
            _bytes = bytes;
            _offset = 0;
        }

        public int Remaining => _bytes.Length - _offset;

        private ReadOnlySpan<byte> Take(int count)
        {
            if (count < 0 || _offset + count > _bytes.Length)
            {
                throw new TypicaFfiInternalException("Read past end of RustBuffer");
            }
            var span = new ReadOnlySpan<byte>(_bytes, _offset, count);
            _offset += count;
            return span;
        }

        public byte ReadU8() => Take(1)[0];
        public sbyte ReadI8() => unchecked((sbyte)Take(1)[0]);
        public ushort ReadU16() => BinaryPrimitives.ReadUInt16BigEndian(Take(2));
        public short ReadI16() => BinaryPrimitives.ReadInt16BigEndian(Take(2));
        public uint ReadU32() => BinaryPrimitives.ReadUInt32BigEndian(Take(4));
        public int ReadI32() => BinaryPrimitives.ReadInt32BigEndian(Take(4));
        public ulong ReadU64() => BinaryPrimitives.ReadUInt64BigEndian(Take(8));
        public long ReadI64() => BinaryPrimitives.ReadInt64BigEndian(Take(8));
        public float ReadF32() => BinaryPrimitives.ReadSingleBigEndian(Take(4));
        public double ReadF64() => BinaryPrimitives.ReadDoubleBigEndian(Take(8));
        public byte[] ReadBytes(int count) => Take(count).ToArray();
        public byte[] ReadAllRemaining() => ReadBytes(Remaining);
    }

    internal sealed class RustBufferBuilder
    {
        private readonly MemoryStream _stream = new();

        public void WriteU8(byte value) => _stream.WriteByte(value);
        public void WriteI8(sbyte value) => _stream.WriteByte(unchecked((byte)value));

        public void WriteU16(ushort value)
        {
            Span<byte> buf = stackalloc byte[2];
            BinaryPrimitives.WriteUInt16BigEndian(buf, value);
            _stream.Write(buf);
        }

        public void WriteI16(short value)
        {
            Span<byte> buf = stackalloc byte[2];
            BinaryPrimitives.WriteInt16BigEndian(buf, value);
            _stream.Write(buf);
        }

        public void WriteU32(uint value)
        {
            Span<byte> buf = stackalloc byte[4];
            BinaryPrimitives.WriteUInt32BigEndian(buf, value);
            _stream.Write(buf);
        }

        public void WriteI32(int value)
        {
            Span<byte> buf = stackalloc byte[4];
            BinaryPrimitives.WriteInt32BigEndian(buf, value);
            _stream.Write(buf);
        }

        public void WriteU64(ulong value)
        {
            Span<byte> buf = stackalloc byte[8];
            BinaryPrimitives.WriteUInt64BigEndian(buf, value);
            _stream.Write(buf);
        }

        public void WriteI64(long value)
        {
            Span<byte> buf = stackalloc byte[8];
            BinaryPrimitives.WriteInt64BigEndian(buf, value);
            _stream.Write(buf);
        }

        public void WriteF32(float value)
        {
            Span<byte> buf = stackalloc byte[4];
            BinaryPrimitives.WriteSingleBigEndian(buf, value);
            _stream.Write(buf);
        }

        public void WriteF64(double value)
        {
            Span<byte> buf = stackalloc byte[8];
            BinaryPrimitives.WriteDoubleBigEndian(buf, value);
            _stream.Write(buf);
        }

        public void WriteBytes(byte[] bytes)
        {
            if (bytes.Length > 0)
            {
                _stream.Write(bytes, 0, bytes.Length);
            }
        }

        public RustBuffer FinalizeRustBuffer()
        {
            var bytes = _stream.ToArray();
            return FfiHelpers.AllocateRustBufferFromBytes(bytes);
        }
    }

"#,
    );
}

fn emit_helpers(out: &mut String, ns: &Namespace) {
    let alloc_fn = &ns.ffi_rustbuffer_alloc.0;
    let free_fn = &ns.ffi_rustbuffer_free.0;
    let _ = writeln!(
        out,
        r#"    internal static class FfiHelpers
    {{
        public static RustBuffer AllocateRustBufferFromBytes(byte[] bytes)
        {{
            if (bytes.Length == 0)
            {{
                return default;
            }}
            var status = new RustCallStatus();
            var rbuf = NativeMethods.{alloc_fn}((ulong)bytes.Length, ref status);
            CheckCallStatus(ref status, null);
            Marshal.Copy(bytes, 0, rbuf.Data, bytes.Length);
            rbuf.Len = (ulong)bytes.Length;
            return rbuf;
        }}

        public static byte[] DrainRustBuffer(RustBuffer rbuf)
        {{
            try
            {{
                if (rbuf.Len == 0 || rbuf.Data == IntPtr.Zero)
                {{
                    return Array.Empty<byte>();
                }}
                var len = checked((int)rbuf.Len);
                var bytes = new byte[len];
                Marshal.Copy(rbuf.Data, bytes, 0, len);
                return bytes;
            }}
            finally
            {{
                FreeRustBuffer(rbuf);
            }}
        }}

        public static void FreeRustBuffer(RustBuffer rbuf)
        {{
            if (rbuf.Data == IntPtr.Zero && rbuf.Capacity == 0 && rbuf.Len == 0)
            {{
                return;
            }}
            var status = new RustCallStatus();
            NativeMethods.{free_fn}(rbuf, ref status);
        }}

        public static T RustCall<T>(Func<RustCallStatus, (T result, RustCallStatus status)> invoker)
        {{
            var status = new RustCallStatus();
            var (result, outStatus) = invoker(status);
            CheckCallStatus(ref outStatus, null);
            return result;
        }}

        public static void RustCallVoid(Func<RustCallStatus, RustCallStatus> invoker)
        {{
            var status = new RustCallStatus();
            var outStatus = invoker(status);
            CheckCallStatus(ref outStatus, null);
        }}

        public static T RustCallWithError<T>(
            Func<RustBuffer, Exception> liftError,
            Func<RustCallStatus, (T result, RustCallStatus status)> invoker)
        {{
            var status = new RustCallStatus();
            var (result, outStatus) = invoker(status);
            CheckCallStatus(ref outStatus, liftError);
            return result;
        }}

        public static void RustCallWithErrorVoid(
            Func<RustBuffer, Exception> liftError,
            Func<RustCallStatus, RustCallStatus> invoker)
        {{
            var status = new RustCallStatus();
            var outStatus = invoker(status);
            CheckCallStatus(ref outStatus, liftError);
        }}

        private static void CheckCallStatus(ref RustCallStatus status, Func<RustBuffer, Exception>? liftError)
        {{
            if (status.Code == 0)
            {{
                return;
            }}
            if (status.Code == 1)
            {{
                if (liftError == null)
                {{
                    FreeRustBuffer(status.ErrorBuf);
                    throw new TypicaFfiInternalException("FFI call failed with unexpected domain error");
                }}
                throw liftError(status.ErrorBuf);
            }}
            if (status.Code == 2)
            {{
                var msg = status.ErrorBuf.Len > 0
                    ? FfiConverterString.Lift(status.ErrorBuf)
                    : "Unknown Rust panic";
                if (status.ErrorBuf.Len == 0)
                {{
                    FreeRustBuffer(status.ErrorBuf);
                }}
                throw new TypicaFfiInternalException(msg);
            }}
            FreeRustBuffer(status.ErrorBuf);
            throw new TypicaFfiInternalException($"Invalid RustCallStatus code: {{status.Code}}");
        }}
    }}
"#
    );
}

fn emit_native_methods(out: &mut String, ns: &Namespace) {
    let contract_fn = &ns.ffi_uniffi_contract_version.0;
    let contract_ver = &ns.correct_contract_version;

    out.push_str(
        r#"    internal static class NativeMethods
    {
        private static int _resolverRegistered;

        static NativeMethods()
        {
            EnsureResolver();
            VerifyContractAndChecksums();
        }

        private static void EnsureResolver()
        {
            if (System.Threading.Interlocked.Exchange(ref _resolverRegistered, 1) == 1)
            {
                return;
            }
            NativeLibrary.SetDllImportResolver(typeof(NativeMethods).Assembly, ResolveLibrary);
        }

        private static IntPtr ResolveLibrary(string libraryName, Assembly assembly, DllImportSearchPath? searchPath)
        {
            if (!string.Equals(libraryName, "typica_ffi", StringComparison.Ordinal))
            {
                return IntPtr.Zero;
            }

            var envLib = Environment.GetEnvironmentVariable("TYPICA_FFI_LIB");
            if (!string.IsNullOrWhiteSpace(envLib) && File.Exists(envLib) && NativeLibrary.TryLoad(envLib, out var envHandle))
            {
                return envHandle;
            }

            var fileName = RuntimeInformation.IsOSPlatform(OSPlatform.Windows)
                ? "typica_ffi.dll"
                : RuntimeInformation.IsOSPlatform(OSPlatform.OSX)
                    ? "libtypica_ffi.dylib"
                    : "libtypica_ffi.so";

            var envDir = Environment.GetEnvironmentVariable("TYPICA_FFI_DIR");
            var candidates = new List<string>();
            if (!string.IsNullOrWhiteSpace(envDir))
            {
                candidates.Add(Path.Combine(envDir, fileName));
            }
            candidates.Add(Path.Combine(AppContext.BaseDirectory, fileName));
            candidates.Add(Path.Combine(AppContext.BaseDirectory, "native", fileName));
            candidates.Add(Path.Combine(AppContext.BaseDirectory, "runtimes", RuntimeInformation.RuntimeIdentifier, "native", fileName));
            if (RuntimeInformation.IsOSPlatform(OSPlatform.Windows))
            {
                candidates.Add(Path.Combine(AppContext.BaseDirectory, "runtimes", "win-x64", "native", fileName));
            }

            foreach (var candidate in candidates)
            {
                if (File.Exists(candidate) && NativeLibrary.TryLoad(candidate, out var handle))
                {
                    return handle;
                }
            }

            if (NativeLibrary.TryLoad(fileName, assembly, searchPath, out var defaultHandle))
            {
                return defaultHandle;
            }
            return IntPtr.Zero;
        }

        private static void VerifyContractAndChecksums()
        {
"#,
    );

    let _ = writeln!(out, "            var contractVersion = {contract_fn}();");
    let _ = writeln!(out, "            if (contractVersion != {contract_ver}u)");
    out.push_str(
        r#"            {
                throw new TypicaFfiInternalException($"UniFFI contract version mismatch: expected {contractVersion}");
            }
"#,
    );
    for cs in &ns.checksums {
        let _ = writeln!(
            out,
            "            if ({}() != {}u) {{ throw new TypicaFfiInternalException(\"UniFFI checksum mismatch for {}\"); }}",
            cs.fn_name.0, cs.checksum, cs.fn_name.0
        );
    }
    out.push_str("        }\n\n");

    let mut seen_funcs = BTreeSet::new();
    for def in &ns.ffi_definitions {
        if let FfiDefinition::RustFunction(func) = def {
            if !seen_funcs.insert(func.name.0.clone()) {
                continue;
            }
            emit_dll_import(out, func);
        }
    }
    out.push_str("    }\n\n");
}

fn emit_dll_import(out: &mut String, func: &FfiFunction) {
    let ret = match &func.return_type.ty {
        Some(ty) => cs_ffi_type(ty),
        None => "void".to_string(),
    };
    let mut params = Vec::new();
    for (idx, arg) in func.arguments.iter().enumerate() {
        let arg_name = format!("arg{idx}");
        params.push(format!("{} {arg_name}", cs_ffi_type(&arg.ty)));
    }
    if func.has_rust_call_status_arg {
        params.push("ref RustCallStatus status".to_string());
    }
    let _ = writeln!(
        out,
        "        [DllImport(\"typica_ffi\", CallingConvention = CallingConvention.Cdecl, EntryPoint = \"{}\")]",
        func.name.0
    );
    let _ = writeln!(
        out,
        "        public static extern {ret} {}({});\n",
        func.name.0,
        params.join(", ")
    );
}

fn emit_builtin_converters(out: &mut String) {
    out.push_str(
        r#"    internal static class FfiConverterUInt8
    {
        public static byte Lift(byte v) => v;
        public static byte Lower(byte v) => v;
        public static byte Read(RustBufferStream s) => s.ReadU8();
        public static void Write(byte v, RustBufferBuilder b) => b.WriteU8(v);
    }

    internal static class FfiConverterInt8
    {
        public static sbyte Lift(sbyte v) => v;
        public static sbyte Lower(sbyte v) => v;
        public static sbyte Read(RustBufferStream s) => s.ReadI8();
        public static void Write(sbyte v, RustBufferBuilder b) => b.WriteI8(v);
    }

    internal static class FfiConverterUInt16
    {
        public static ushort Lift(ushort v) => v;
        public static ushort Lower(ushort v) => v;
        public static ushort Read(RustBufferStream s) => s.ReadU16();
        public static void Write(ushort v, RustBufferBuilder b) => b.WriteU16(v);
    }

    internal static class FfiConverterInt16
    {
        public static short Lift(short v) => v;
        public static short Lower(short v) => v;
        public static short Read(RustBufferStream s) => s.ReadI16();
        public static void Write(short v, RustBufferBuilder b) => b.WriteI16(v);
    }

    internal static class FfiConverterUInt32
    {
        public static uint Lift(uint v) => v;
        public static uint Lower(uint v) => v;
        public static uint Read(RustBufferStream s) => s.ReadU32();
        public static void Write(uint v, RustBufferBuilder b) => b.WriteU32(v);
    }

    internal static class FfiConverterInt32
    {
        public static int Lift(int v) => v;
        public static int Lower(int v) => v;
        public static int Read(RustBufferStream s) => s.ReadI32();
        public static void Write(int v, RustBufferBuilder b) => b.WriteI32(v);
    }

    internal static class FfiConverterUInt64
    {
        public static ulong Lift(ulong v) => v;
        public static ulong Lower(ulong v) => v;
        public static ulong Read(RustBufferStream s) => s.ReadU64();
        public static void Write(ulong v, RustBufferBuilder b) => b.WriteU64(v);
    }

    internal static class FfiConverterInt64
    {
        public static long Lift(long v) => v;
        public static long Lower(long v) => v;
        public static long Read(RustBufferStream s) => s.ReadI64();
        public static void Write(long v, RustBufferBuilder b) => b.WriteI64(v);
    }

    internal static class FfiConverterFloat32
    {
        public static float Lift(float v) => v;
        public static float Lower(float v) => v;
        public static float Read(RustBufferStream s) => s.ReadF32();
        public static void Write(float v, RustBufferBuilder b) => b.WriteF32(v);
    }

    internal static class FfiConverterFloat64
    {
        public static double Lift(double v) => v;
        public static double Lower(double v) => v;
        public static double Read(RustBufferStream s) => s.ReadF64();
        public static void Write(double v, RustBufferBuilder b) => b.WriteF64(v);
    }

    internal static class FfiConverterBoolean
    {
        public static bool Lift(sbyte v) => v != 0;
        public static sbyte Lower(bool v) => (sbyte)(v ? 1 : 0);
        public static bool Read(RustBufferStream s) => s.ReadI8() != 0;
        public static void Write(bool v, RustBufferBuilder b) => b.WriteI8((sbyte)(v ? 1 : 0));
    }

    internal static class FfiConverterString
    {
        public static string Lift(RustBuffer buf)
        {
            var bytes = FfiHelpers.DrainRustBuffer(buf);
            return Encoding.UTF8.GetString(bytes);
        }

        public static RustBuffer Lower(string value)
        {
            var bytes = Encoding.UTF8.GetBytes(value);
            return FfiHelpers.AllocateRustBufferFromBytes(bytes);
        }

        public static string Read(RustBufferStream s)
        {
            var len = s.ReadI32();
            if (len < 0)
            {
                throw new TypicaFfiInternalException("Negative string length in RustBuffer");
            }
            var bytes = s.ReadBytes(len);
            return Encoding.UTF8.GetString(bytes);
        }

        public static void Write(string value, RustBufferBuilder b)
        {
            var bytes = Encoding.UTF8.GetBytes(value);
            b.WriteI32(bytes.Length);
            b.WriteBytes(bytes);
        }
    }

    internal static class FfiConverterBytes
    {
        public static byte[] Lift(RustBuffer buf)
        {
            var bytes = FfiHelpers.DrainRustBuffer(buf);
            var stream = new RustBufferStream(bytes);
            var value = Read(stream);
            if (stream.Remaining != 0)
            {
                throw new TypicaFfiInternalException("Junk bytes left in RustBuffer");
            }
            return value;
        }

        public static RustBuffer Lower(byte[] value)
        {
            var builder = new RustBufferBuilder();
            Write(value, builder);
            return builder.FinalizeRustBuffer();
        }

        public static byte[] Read(RustBufferStream s)
        {
            var len = s.ReadI32();
            if (len < 0)
            {
                throw new TypicaFfiInternalException("Negative bytes length in RustBuffer");
            }
            return s.ReadBytes(len);
        }

        public static void Write(byte[] value, RustBufferBuilder b)
        {
            b.WriteI32(value.Length);
            b.WriteBytes(value);
        }
    }

"#,
    );
}

fn emit_enum(out: &mut String, ns: &Namespace, en: &Enum) {
    let is_error = matches!(
        en.shape,
        uniffi_bindgen::pipeline::initial::EnumShape::Error { .. }
    );
    if is_error {
        let ex_name = cs_exception_class(&en.name);
        let _ = writeln!(out, "    public abstract class {ex_name} : Exception");
        out.push_str("    {\n");
        let _ = writeln!(
            out,
            "        protected {ex_name}(string message) : base(message) {{ }}\n"
        );
        for v in &en.variants {
            let v_name = &v.name;
            if v.fields.is_empty() || (v.fields.len() == 1 && v.fields[0].name == "message") {
                let _ = writeln!(
                    out,
                    "        public sealed class {v_name} : {ex_name} {{ public {v_name}(string message) : base(message) {{ }} }}"
                );
            } else {
                let params: Vec<String> = v
                    .fields
                    .iter()
                    .map(|f| {
                        format!(
                            "{} {}",
                            cs_public_type(ns, &f.ty.ty),
                            to_camel_case(&f.name)
                        )
                    })
                    .collect();
                let props: Vec<String> = v
                    .fields
                    .iter()
                    .map(|f| {
                        format!(
                            "public {} {} {{ get; }}",
                            cs_public_type(ns, &f.ty.ty),
                            to_pascal_case(&f.name)
                        )
                    })
                    .collect();
                let assigns: Vec<String> = v
                    .fields
                    .iter()
                    .map(|f| format!("{} = {};", to_pascal_case(&f.name), to_camel_case(&f.name)))
                    .collect();
                let _ = writeln!(
                    out,
                    "        public sealed class {v_name} : {ex_name} {{ {} public {v_name}({}) : base(\"{v_name}\") {{ {} }} }}",
                    props.join(" "),
                    params.join(", "),
                    assigns.join(" ")
                );
            }
        }
        out.push_str("    }\n\n");

        let conv = converter_name(&en.self_type);
        let _ = writeln!(out, "    internal static class {conv}");
        out.push_str("    {\n");
        let _ = writeln!(out, "        public static {ex_name} Lift(RustBuffer buf)");
        out.push_str("        {\n");
        out.push_str("            var bytes = FfiHelpers.DrainRustBuffer(buf);\n");
        out.push_str("            var s = new RustBufferStream(bytes);\n");
        out.push_str("            var val = Read(s);\n");
        out.push_str("            if (s.Remaining != 0) { throw new TypicaFfiInternalException(\"Junk bytes in error buffer\"); }\n");
        out.push_str("            return val;\n");
        out.push_str("        }\n\n");
        let _ = writeln!(
            out,
            "        public static {ex_name} Read(RustBufferStream s)"
        );
        out.push_str("        {\n");
        out.push_str("            var variant = s.ReadI32();\n");
        out.push_str("            return variant switch\n");
        out.push_str("            {\n");
        for (idx, v) in en.variants.iter().enumerate() {
            let v_idx = idx + 1;
            let v_name = &v.name;
            if matches!(
                en.shape,
                uniffi_bindgen::pipeline::initial::EnumShape::Error { flat: true }
            ) {
                let _ = writeln!(
                    out,
                    "                {v_idx} => new {ex_name}.{v_name}(FfiConverterString.Read(s)),"
                );
            } else {
                let reads: Vec<String> = v
                    .fields
                    .iter()
                    .map(|f| format!("{}.Read(s)", converter_name(&f.ty)))
                    .collect();
                let _ = writeln!(
                    out,
                    "                {v_idx} => new {ex_name}.{v_name}({}),",
                    reads.join(", ")
                );
            }
        }
        out.push_str("                _ => throw new TypicaFfiInternalException($\"Unknown error variant: {variant}\")\n");
        out.push_str("            };\n");
        out.push_str("        }\n");
        out.push_str("    }\n\n");
        return;
    }

    if en.is_flat {
        let _ = writeln!(out, "    public enum {}", en.name);
        out.push_str("    {\n");
        for (idx, v) in en.variants.iter().enumerate() {
            let v_idx = idx + 1;
            let _ = writeln!(out, "        {} = {v_idx},", v.name);
        }
        out.push_str("    }\n\n");

        let conv = converter_name(&en.self_type);
        let _ = writeln!(out, "    internal static class {conv}");
        out.push_str("    {\n");
        let _ = writeln!(
            out,
            "        public static {} Lift(RustBuffer buf)",
            en.name
        );
        out.push_str("        {\n");
        out.push_str("            var bytes = FfiHelpers.DrainRustBuffer(buf);\n");
        out.push_str("            var s = new RustBufferStream(bytes);\n");
        out.push_str("            var val = Read(s);\n");
        out.push_str("            if (s.Remaining != 0) { throw new TypicaFfiInternalException(\"Junk bytes in enum buffer\"); }\n");
        out.push_str("            return val;\n");
        out.push_str("        }\n\n");
        let _ = writeln!(
            out,
            "        public static RustBuffer Lower({} value)",
            en.name
        );
        out.push_str("        {\n");
        out.push_str("            var b = new RustBufferBuilder();\n");
        out.push_str("            Write(value, b);\n");
        out.push_str("            return b.FinalizeRustBuffer();\n");
        out.push_str("        }\n\n");
        let _ = writeln!(
            out,
            "        public static {} Read(RustBufferStream s)",
            en.name
        );
        out.push_str("        {\n");
        out.push_str("            var variant = s.ReadI32();\n");
        out.push_str("            return variant switch\n");
        out.push_str("            {\n");
        for (idx, v) in en.variants.iter().enumerate() {
            let v_idx = idx + 1;
            let _ = writeln!(out, "                {v_idx} => {}.{},", en.name, v.name);
        }
        out.push_str("                _ => throw new TypicaFfiInternalException($\"Unknown enum variant: {variant}\")\n");
        out.push_str("            };\n");
        out.push_str("        }\n\n");
        let _ = writeln!(
            out,
            "        public static void Write({} value, RustBufferBuilder b)",
            en.name
        );
        out.push_str("        {\n");
        out.push_str("            switch (value)\n");
        out.push_str("            {\n");
        for (idx, v) in en.variants.iter().enumerate() {
            let v_idx = idx + 1;
            let _ = writeln!(
                out,
                "                case {}.{}: b.WriteI32({v_idx}); break;",
                en.name, v.name
            );
        }
        out.push_str("                default: throw new TypicaFfiInternalException($\"Unknown enum value: {value}\");\n");
        out.push_str("            }\n");
        out.push_str("        }\n");
        out.push_str("    }\n\n");
    } else {
        let _ = writeln!(out, "    public abstract record {}", en.name);
        out.push_str("    {\n");
        for v in &en.variants {
            let v_name = &v.name;
            if v.fields.is_empty() {
                let _ = writeln!(
                    out,
                    "        public sealed record {v_name}() : {};",
                    en.name
                );
            } else {
                let fields: Vec<String> = v
                    .fields
                    .iter()
                    .map(|f| {
                        format!(
                            "{} {}",
                            cs_public_type(ns, &f.ty.ty),
                            safe_member_name(v_name, &f.name)
                        )
                    })
                    .collect();
                let _ = writeln!(
                    out,
                    "        public sealed record {v_name}({}) : {};",
                    fields.join(", "),
                    en.name
                );
            }
        }
        out.push_str("    }\n\n");

        let conv = converter_name(&en.self_type);
        let _ = writeln!(out, "    internal static class {conv}");
        out.push_str("    {\n");
        let _ = writeln!(
            out,
            "        public static {} Lift(RustBuffer buf)",
            en.name
        );
        out.push_str("        {\n");
        out.push_str("            var bytes = FfiHelpers.DrainRustBuffer(buf);\n");
        out.push_str("            var s = new RustBufferStream(bytes);\n");
        out.push_str("            var val = Read(s);\n");
        out.push_str("            if (s.Remaining != 0) { throw new TypicaFfiInternalException(\"Junk bytes in enum buffer\"); }\n");
        out.push_str("            return val;\n");
        out.push_str("        }\n\n");
        let _ = writeln!(
            out,
            "        public static RustBuffer Lower({} value)",
            en.name
        );
        out.push_str("        {\n");
        out.push_str("            var b = new RustBufferBuilder();\n");
        out.push_str("            Write(value, b);\n");
        out.push_str("            return b.FinalizeRustBuffer();\n");
        out.push_str("        }\n\n");
        let _ = writeln!(
            out,
            "        public static {} Read(RustBufferStream s)",
            en.name
        );
        out.push_str("        {\n");
        out.push_str("            var variant = s.ReadI32();\n");
        out.push_str("            return variant switch\n");
        out.push_str("            {\n");
        for (idx, v) in en.variants.iter().enumerate() {
            let v_idx = idx + 1;
            let v_name = &v.name;
            let reads: Vec<String> = v
                .fields
                .iter()
                .map(|f| format!("{}.Read(s)", converter_name(&f.ty)))
                .collect();
            let _ = writeln!(
                out,
                "                {v_idx} => new {}.{v_name}({}),",
                en.name,
                reads.join(", ")
            );
        }
        out.push_str("                _ => throw new TypicaFfiInternalException($\"Unknown enum variant: {variant}\")\n");
        out.push_str("            };\n");
        out.push_str("        }\n\n");
        let _ = writeln!(
            out,
            "        public static void Write({} value, RustBufferBuilder b)",
            en.name
        );
        out.push_str("        {\n");
        out.push_str("            switch (value)\n");
        out.push_str("            {\n");
        for (idx, v) in en.variants.iter().enumerate() {
            let v_idx = idx + 1;
            let v_name = &v.name;
            let _ = writeln!(out, "                case {}.{v_name} v{v_idx}:", en.name);
            let _ = writeln!(out, "                    b.WriteI32({v_idx});");
            for f in &v.fields {
                let _ = writeln!(
                    out,
                    "                    {}.Write(v{v_idx}.{}, b);",
                    converter_name(&f.ty),
                    safe_member_name(v_name, &f.name)
                );
            }
            out.push_str("                    break;\n");
        }
        out.push_str("                default: throw new TypicaFfiInternalException($\"Unknown enum value: {value}\");\n");
        out.push_str("            }\n");
        out.push_str("        }\n");
        out.push_str("    }\n\n");
    }
}

fn emit_record(out: &mut String, ns: &Namespace, rec: &Record) {
    let props: Vec<String> = rec
        .fields
        .iter()
        .map(|f| {
            format!(
                "{} {}",
                cs_public_type(ns, &f.ty.ty),
                safe_member_name(&rec.name, &f.name)
            )
        })
        .collect();
    let _ = writeln!(
        out,
        "    public sealed record {}({});\n",
        rec.name,
        props.join(", ")
    );

    let conv = converter_name(&rec.self_type);
    let _ = writeln!(out, "    internal static class {conv}");
    out.push_str("    {\n");
    let _ = writeln!(
        out,
        "        public static {} Lift(RustBuffer buf)",
        rec.name
    );
    out.push_str("        {\n");
    out.push_str("            var bytes = FfiHelpers.DrainRustBuffer(buf);\n");
    out.push_str("            var s = new RustBufferStream(bytes);\n");
    out.push_str("            var val = Read(s);\n");
    out.push_str("            if (s.Remaining != 0) { throw new TypicaFfiInternalException(\"Junk bytes in record buffer\"); }\n");
    out.push_str("            return val;\n");
    out.push_str("        }\n\n");
    let _ = writeln!(
        out,
        "        public static RustBuffer Lower({} value)",
        rec.name
    );
    out.push_str("        {\n");
    out.push_str("            var b = new RustBufferBuilder();\n");
    out.push_str("            Write(value, b);\n");
    out.push_str("            return b.FinalizeRustBuffer();\n");
    out.push_str("        }\n\n");
    let _ = writeln!(
        out,
        "        public static {} Read(RustBufferStream s)",
        rec.name
    );
    out.push_str("        {\n");
    let reads: Vec<String> = rec
        .fields
        .iter()
        .map(|f| format!("{}.Read(s)", converter_name(&f.ty)))
        .collect();
    let _ = writeln!(
        out,
        "            return new {}({});",
        rec.name,
        reads.join(", ")
    );
    out.push_str("        }\n\n");
    let _ = writeln!(
        out,
        "        public static void Write({} value, RustBufferBuilder b)",
        rec.name
    );
    out.push_str("        {\n");
    for f in &rec.fields {
        let _ = writeln!(
            out,
            "            {}.Write(value.{}, b);",
            converter_name(&f.ty),
            safe_member_name(&rec.name, &f.name)
        );
    }
    out.push_str("        }\n");
    out.push_str("    }\n\n");
}

fn emit_callable_body(
    out: &mut String,
    ns: &Namespace,
    callable: &Callable,
    self_expr: Option<&str>,
    is_constructor_return: bool,
    iface_name: Option<&str>,
) {
    for arg in &callable.arguments {
        if is_nullable_value_or_ref_nonnull(ns, &arg.ty.ty) {
            let param = to_camel_case(&arg.name);
            let _ = writeln!(
                out,
                "            ArgumentNullException.ThrowIfNull({param});"
            );
        }
    }
    let mut lowered_args = Vec::new();
    if let Some(se) = self_expr {
        lowered_args.push(se.to_string());
    }
    for arg in &callable.arguments {
        let param = to_camel_case(&arg.name);
        lowered_args.push(format!("{}.Lower({param})", converter_name(&arg.ty)));
    }
    lowered_args.push("ref s".to_string());

    let ffi_fn = &callable.ffi_func.0;
    let call_expr = format!("NativeMethods.{ffi_fn}({})", lowered_args.join(", "));
    let error_lift = callable
        .throws_type
        .ty
        .as_ref()
        .map(|e| format!("buf => {}.Lift(buf)", converter_name(e)));

    if is_constructor_return {
        let cls = iface_name.expect("iface name for constructor");
        let helper = match error_lift {
            Some(lift) => format!(
                "FfiHelpers.RustCallWithError({lift}, s => (NativeMethods.{ffi_fn}({}), s))",
                lowered_args.join(", ")
            ),
            None => format!(
                "FfiHelpers.RustCall(s => (NativeMethods.{ffi_fn}({}), s))",
                lowered_args.join(", ")
            ),
        };
        let _ = writeln!(out, "            var handle = {helper};");
        let _ = writeln!(out, "            return new {cls}(handle);");
        return;
    }

    match &callable.return_type.ty {
        Some(ret_ty) => {
            let helper = match error_lift {
                Some(lift) => {
                    format!("FfiHelpers.RustCallWithError({lift}, s => ({call_expr}, s))")
                }
                None => format!("FfiHelpers.RustCall(s => ({call_expr}, s))"),
            };
            let _ = writeln!(out, "            var raw = {helper};");
            let _ = writeln!(
                out,
                "            return {}.Lift(raw);",
                converter_name(ret_ty)
            );
        }
        None => {
            let helper = match error_lift {
                Some(lift) => format!(
                    "FfiHelpers.RustCallWithErrorVoid({lift}, s => {{ {call_expr}; return s; }});"
                ),
                None => format!("FfiHelpers.RustCallVoid(s => {{ {call_expr}; return s; }});"),
            };
            let _ = writeln!(out, "            {helper}");
        }
    }
}

fn emit_interface(out: &mut String, ns: &Namespace, iface: &Interface) {
    let cls = &iface.name;
    let clone_fn = &iface.ffi_func_clone.0;
    let free_fn = &iface.ffi_func_free.0;
    let _ = writeln!(out, "    public sealed class {cls} : IDisposable");
    out.push_str("    {\n");
    out.push_str("        private ulong _handle;\n");
    out.push_str("        private readonly object _handleLock = new();\n");
    out.push_str("        private bool _disposed;\n\n");
    let _ = writeln!(out, "        internal {cls}(ulong handle)");
    out.push_str("        {\n");
    out.push_str("            _handle = handle;\n");
    out.push_str("        }\n\n");
    let _ = writeln!(out, "        ~{cls}()");
    out.push_str("        {\n");
    out.push_str("            ReleaseHandle(false);\n");
    out.push_str("        }\n\n");
    out.push_str("        public void Dispose()\n");
    out.push_str("        {\n");
    out.push_str("            ReleaseHandle(true);\n");
    out.push_str("            GC.SuppressFinalize(this);\n");
    out.push_str("        }\n\n");
    out.push_str("        private void ReleaseHandle(bool disposing)\n");
    out.push_str("        {\n");
    out.push_str("            if (!disposing && Environment.HasShutdownStarted)\n");
    out.push_str("            {\n");
    out.push_str("                return;\n");
    out.push_str("            }\n");
    out.push_str("            ulong handle;\n");
    out.push_str("            lock (_handleLock)\n");
    out.push_str("            {\n");
    out.push_str("                if (_disposed)\n");
    out.push_str("                {\n");
    out.push_str("                    return;\n");
    out.push_str("                }\n");
    out.push_str("                _disposed = true;\n");
    out.push_str("                handle = _handle;\n");
    out.push_str("                _handle = 0;\n");
    out.push_str("            }\n");
    out.push_str("            if (handle != 0)\n");
    out.push_str("            {\n");
    let _ = writeln!(
        out,
        "                FfiHelpers.RustCallVoid(s => {{ NativeMethods.{free_fn}(handle, ref s); return s; }});"
    );
    out.push_str("            }\n");
    out.push_str("        }\n\n");
    out.push_str("        internal ulong CloneHandle()\n");
    out.push_str("        {\n");
    out.push_str("            lock (_handleLock)\n");
    out.push_str("            {\n");
    let _ = writeln!(
        out,
        "                ObjectDisposedException.ThrowIf(_disposed || _handle == 0, typeof({cls}));"
    );
    let _ = writeln!(
        out,
        "                return FfiHelpers.RustCall(s => (NativeMethods.{clone_fn}(_handle, ref s), s));"
    );
    out.push_str("            }\n");
    out.push_str("        }\n\n");

    for cons in &iface.constructors {
        let method_name = to_pascal_case(&cons.callable.name);
        let params: Vec<String> = cons
            .callable
            .arguments
            .iter()
            .map(|a| {
                format!(
                    "{} {}",
                    cs_public_type(ns, &a.ty.ty),
                    to_camel_case(&a.name)
                )
            })
            .collect();
        let _ = writeln!(
            out,
            "        public static {cls} {method_name}({})",
            params.join(", ")
        );
        out.push_str("        {\n");
        emit_callable_body(out, ns, &cons.callable, None, true, Some(cls));
        out.push_str("        }\n\n");
    }

    for meth in &iface.methods {
        let method_name = to_pascal_case(&meth.callable.name);
        let ret = match &meth.callable.return_type.ty {
            Some(t) => cs_public_type(ns, &t.ty),
            None => "void".to_string(),
        };
        let params: Vec<String> = meth
            .callable
            .arguments
            .iter()
            .map(|a| {
                format!(
                    "{} {}",
                    cs_public_type(ns, &a.ty.ty),
                    to_camel_case(&a.name)
                )
            })
            .collect();
        let _ = writeln!(
            out,
            "        public {ret} {method_name}({})",
            params.join(", ")
        );
        out.push_str("        {\n");
        emit_callable_body(out, ns, &meth.callable, Some("CloneHandle()"), false, None);
        out.push_str("        }\n\n");
    }

    out.push_str("    }\n\n");

    let conv = converter_name(&iface.self_type);
    let _ = writeln!(out, "    internal static class {conv}");
    out.push_str("    {\n");
    let _ = writeln!(
        out,
        "        public static {cls} Lift(ulong handle) => new {cls}(handle);"
    );
    let _ = writeln!(
        out,
        "        public static ulong Lower({cls} value) => value.CloneHandle();"
    );
    let _ = writeln!(out, "        public static {cls} Read(RustBufferStream s)");
    out.push_str("        {\n");
    out.push_str("            var handle = s.ReadU64();\n");
    out.push_str("            if (handle == 0) { throw new TypicaFfiInternalException(\"Null handle in RustBuffer\"); }\n");
    let _ = writeln!(out, "            return Lift(handle);");
    out.push_str("        }\n");
    let _ = writeln!(
        out,
        "        public static void Write({cls} value, RustBufferBuilder b) => b.WriteU64(Lower(value));"
    );
    out.push_str("    }\n\n");
}

fn emit_compound_converter(out: &mut String, ns: &Namespace, td: &TypeDefinition) {
    match td {
        TypeDefinition::Optional(opt) => {
            let conv = converter_name(&opt.self_type);
            let inner_conv = converter_name(&opt.inner);
            let inner_cs = cs_public_type(ns, &opt.inner.ty);
            let is_val_type = matches!(
                opt.inner.ty,
                Type::UInt8
                    | Type::Int8
                    | Type::UInt16
                    | Type::Int16
                    | Type::UInt32
                    | Type::Int32
                    | Type::UInt64
                    | Type::Int64
                    | Type::Float32
                    | Type::Float64
                    | Type::Boolean
            ) || matches!(
                opt.inner.ty,
                Type::Enum { ref name, .. } if ns.type_definitions.iter().any(|d| matches!(d, TypeDefinition::Enum(e) if &e.name == name && e.is_flat))
            );
            let _ = writeln!(out, "    internal static class {conv}");
            out.push_str("    {\n");
            let _ = writeln!(
                out,
                "        public static {inner_cs}? Lift(RustBuffer buf)"
            );
            out.push_str("        {\n");
            out.push_str("            var bytes = FfiHelpers.DrainRustBuffer(buf);\n");
            out.push_str("            var s = new RustBufferStream(bytes);\n");
            out.push_str("            var val = Read(s);\n");
            out.push_str("            if (s.Remaining != 0) { throw new TypicaFfiInternalException(\"Junk bytes in optional buffer\"); }\n");
            out.push_str("            return val;\n");
            out.push_str("        }\n\n");
            let _ = writeln!(
                out,
                "        public static RustBuffer Lower({inner_cs}? value)"
            );
            out.push_str("        {\n");
            out.push_str("            var b = new RustBufferBuilder();\n");
            out.push_str("            Write(value, b);\n");
            out.push_str("            return b.FinalizeRustBuffer();\n");
            out.push_str("        }\n\n");
            let _ = writeln!(
                out,
                "        public static {inner_cs}? Read(RustBufferStream s)"
            );
            out.push_str("        {\n");
            out.push_str("            var flag = s.ReadU8();\n");
            out.push_str("            return flag switch\n");
            out.push_str("            {\n");
            out.push_str("                0 => null,\n");
            let _ = writeln!(out, "                1 => {inner_conv}.Read(s),");
            out.push_str("                _ => throw new TypicaFfiInternalException($\"Unexpected option flag: {flag}\")\n");
            out.push_str("            };\n");
            out.push_str("        }\n\n");
            let _ = writeln!(
                out,
                "        public static void Write({inner_cs}? value, RustBufferBuilder b)"
            );
            out.push_str("        {\n");
            if is_val_type {
                out.push_str("            if (!value.HasValue)\n");
                out.push_str("            {\n");
                out.push_str("                b.WriteU8(0);\n");
                out.push_str("                return;\n");
                out.push_str("            }\n");
                out.push_str("            b.WriteU8(1);\n");
                let _ = writeln!(out, "            {inner_conv}.Write(value.Value, b);");
            } else {
                out.push_str("            if (value is null)\n");
                out.push_str("            {\n");
                out.push_str("                b.WriteU8(0);\n");
                out.push_str("                return;\n");
                out.push_str("            }\n");
                out.push_str("            b.WriteU8(1);\n");
                let _ = writeln!(out, "            {inner_conv}.Write(value, b);");
            }
            out.push_str("        }\n");
            out.push_str("    }\n\n");
        }
        TypeDefinition::Sequence(seq) => {
            let conv = converter_name(&seq.self_type);
            let inner_conv = converter_name(&seq.inner);
            let inner_cs = cs_public_type(ns, &seq.inner.ty);
            let _ = writeln!(out, "    internal static class {conv}");
            out.push_str("    {\n");
            let _ = writeln!(
                out,
                "        public static IReadOnlyList<{inner_cs}> Lift(RustBuffer buf)"
            );
            out.push_str("        {\n");
            out.push_str("            var bytes = FfiHelpers.DrainRustBuffer(buf);\n");
            out.push_str("            var s = new RustBufferStream(bytes);\n");
            out.push_str("            var val = Read(s);\n");
            out.push_str("            if (s.Remaining != 0) { throw new TypicaFfiInternalException(\"Junk bytes in sequence buffer\"); }\n");
            out.push_str("            return val;\n");
            out.push_str("        }\n\n");
            let _ = writeln!(
                out,
                "        public static RustBuffer Lower(IReadOnlyList<{inner_cs}> value)"
            );
            out.push_str("        {\n");
            out.push_str("            var b = new RustBufferBuilder();\n");
            out.push_str("            Write(value, b);\n");
            out.push_str("            return b.FinalizeRustBuffer();\n");
            out.push_str("        }\n\n");
            let _ = writeln!(
                out,
                "        public static IReadOnlyList<{inner_cs}> Read(RustBufferStream s)"
            );
            out.push_str("        {\n");
            out.push_str("            var count = s.ReadI32();\n");
            out.push_str("            if (count < 0) { throw new TypicaFfiInternalException(\"Negative sequence length\"); }\n");
            let _ = writeln!(out, "            var list = new List<{inner_cs}>(count);");
            out.push_str("            for (var i = 0; i < count; i++)\n");
            out.push_str("            {\n");
            let _ = writeln!(out, "                list.Add({inner_conv}.Read(s));");
            out.push_str("            }\n");
            out.push_str("            return list;\n");
            out.push_str("        }\n\n");
            let _ = writeln!(
                out,
                "        public static void Write(IReadOnlyList<{inner_cs}> value, RustBufferBuilder b)"
            );
            out.push_str("        {\n");
            out.push_str("            b.WriteI32(value.Count);\n");
            out.push_str("            for (var i = 0; i < value.Count; i++)\n");
            out.push_str("            {\n");
            let _ = writeln!(out, "                {inner_conv}.Write(value[i], b);");
            out.push_str("            }\n");
            out.push_str("        }\n");
            out.push_str("    }\n\n");
        }
        TypeDefinition::Map(map) => {
            let conv = converter_name(&map.self_type);
            let key_conv = converter_name(&map.key);
            let val_conv = converter_name(&map.value);
            let key_cs = cs_public_type(ns, &map.key.ty);
            let val_cs = cs_public_type(ns, &map.value.ty);
            let _ = writeln!(out, "    internal static class {conv}");
            out.push_str("    {\n");
            let _ = writeln!(
                out,
                "        public static IReadOnlyDictionary<{key_cs}, {val_cs}> Lift(RustBuffer buf)"
            );
            out.push_str("        {\n");
            out.push_str("            var bytes = FfiHelpers.DrainRustBuffer(buf);\n");
            out.push_str("            var s = new RustBufferStream(bytes);\n");
            out.push_str("            var val = Read(s);\n");
            out.push_str("            if (s.Remaining != 0) { throw new TypicaFfiInternalException(\"Junk bytes in map buffer\"); }\n");
            out.push_str("            return val;\n");
            out.push_str("        }\n\n");
            let _ = writeln!(
                out,
                "        public static RustBuffer Lower(IReadOnlyDictionary<{key_cs}, {val_cs}> value)"
            );
            out.push_str("        {\n");
            out.push_str("            var b = new RustBufferBuilder();\n");
            out.push_str("            Write(value, b);\n");
            out.push_str("            return b.FinalizeRustBuffer();\n");
            out.push_str("        }\n\n");
            let _ = writeln!(
                out,
                "        public static IReadOnlyDictionary<{key_cs}, {val_cs}> Read(RustBufferStream s)"
            );
            out.push_str("        {\n");
            out.push_str("            var count = s.ReadI32();\n");
            out.push_str("            if (count < 0) { throw new TypicaFfiInternalException(\"Negative map length\"); }\n");
            let _ = writeln!(
                out,
                "            var dict = new Dictionary<{key_cs}, {val_cs}>(count);"
            );
            out.push_str("            for (var i = 0; i < count; i++)\n");
            out.push_str("            {\n");
            let _ = writeln!(out, "                var k = {key_conv}.Read(s);");
            let _ = writeln!(out, "                var v = {val_conv}.Read(s);");
            out.push_str("                dict[k] = v;\n");
            out.push_str("            }\n");
            out.push_str("            return dict;\n");
            out.push_str("        }\n\n");
            let _ = writeln!(
                out,
                "        public static void Write(IReadOnlyDictionary<{key_cs}, {val_cs}> value, RustBufferBuilder b)"
            );
            out.push_str("        {\n");
            out.push_str("            b.WriteI32(value.Count);\n");
            out.push_str("            foreach (var kv in value)\n");
            out.push_str("            {\n");
            let _ = writeln!(out, "                {key_conv}.Write(kv.Key, b);");
            let _ = writeln!(out, "                {val_conv}.Write(kv.Value, b);");
            out.push_str("            }\n");
            out.push_str("        }\n");
            out.push_str("    }\n\n");
        }
        _ => {}
    }
}

fn emit_functions(out: &mut String, ns: &Namespace, functions: &[Function]) {
    out.push_str("    public static class TypicaFfiMethods\n");
    out.push_str("    {\n");
    for func in functions {
        let method_name = to_pascal_case(&func.callable.name);
        let ret = match &func.callable.return_type.ty {
            Some(t) => cs_public_type(ns, &t.ty),
            None => "void".to_string(),
        };
        let params: Vec<String> = func
            .callable
            .arguments
            .iter()
            .map(|a| {
                format!(
                    "{} {}",
                    cs_public_type(ns, &a.ty.ty),
                    to_camel_case(&a.name)
                )
            })
            .collect();
        let _ = writeln!(
            out,
            "        public static {ret} {method_name}({})",
            params.join(", ")
        );
        out.push_str("        {\n");
        emit_callable_body(out, ns, &func.callable, None, false, None);
        out.push_str("        }\n\n");
    }
    out.push_str("    }\n");
}

fn generate_cs(root: &general::Root, crate_filter: Option<&str>) -> String {
    let mut out = String::new();
    emit_header(&mut out);

    let mut emitted_converters = HashMap::<String, ()>::new();
    for ns in root.namespaces.values() {
        if let Some(filter) = crate_filter
            && ns.crate_name != filter
        {
            continue;
        }
        emit_helpers(&mut out, ns);
        emit_native_methods(&mut out, ns);
        emit_builtin_converters(&mut out);
        for td in &ns.type_definitions {
            match td {
                TypeDefinition::Enum(en) => emit_enum(&mut out, ns, en),
                TypeDefinition::Record(rec) => emit_record(&mut out, ns, rec),
                TypeDefinition::Interface(iface) => emit_interface(&mut out, ns, iface),
                TypeDefinition::Optional(_)
                | TypeDefinition::Sequence(_)
                | TypeDefinition::Map(_) => {
                    let key = td.type_node().canonical_name.clone();
                    if emitted_converters.insert(key, ()).is_none() {
                        emit_compound_converter(&mut out, ns, td);
                    }
                }
                _ => {}
            }
        }
        emit_functions(&mut out, ns, &ns.functions);
    }
    out.push_str("}\n");
    out
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 3 {
        eprintln!(
            "usage: {} <library_path> <cs_out_file>",
            args.first()
                .map(String::as_str)
                .unwrap_or("typica-cs-bindgen")
        );
        process::exit(2);
    }
    let source = Utf8PathBuf::from(&args[1]);
    let cs_out = Utf8PathBuf::from(&args[2]);

    let loader = BindgenLoader::new(BindgenPaths::default(), GlobalConfig::default());
    let metadata = loader.load_metadata(&source).unwrap_or_else(|e| {
        eprintln!("failed to load metadata: {e}");
        process::exit(1);
    });
    let initial_root = loader
        .load_pipeline_initial_root(&source, metadata)
        .unwrap_or_else(|e| {
            eprintln!("failed to build initial IR: {e}");
            process::exit(1);
        });
    let root = general::pipeline("cs")
        .execute(initial_root)
        .unwrap_or_else(|e| {
            eprintln!("failed to run UniFFI general pipeline: {e}");
            process::exit(1);
        });

    let cs_source = generate_cs(&root, Some("typica_ffi"));
    if let Some(parent) = cs_out.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).unwrap_or_else(|e| {
            eprintln!("failed to create output directory: {e}");
            process::exit(1);
        });
    }
    fs::write(&cs_out, cs_source).unwrap_or_else(|e| {
        eprintln!("failed to write C# bindings: {e}");
        process::exit(1);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn generates_m11_blob_thumbnail_and_watch_bindings_from_udl() {
        let udl = r#"
namespace typica_ffi {};

[Error]
enum FfiError {
    "Sync",
};

dictionary FfiWatchReport {
    u64 events_received;
    u64 pulls_run;
    u64 pushes_run;
    u64 reconnects;
    u64 last_synced_seq;
    string stop_reason;
};

interface TypicaWorkspace {
    [Throws=FfiError]
    void upload_blob(string sha256);
    [Throws=FfiError]
    bytes fetch_blob(string sha256, boolean pinned);
    [Throws=FfiError]
    void upload_blob_thumbnail(string sha256, bytes bytes, string mime_type);
    [Throws=FfiError]
    bytes? fetch_blob_thumbnail(string sha256);
    [Throws=FfiError]
    FfiWatchReport watch_sync_once(u64? max_events, u64? timeout_secs, boolean pull_only);
};
"#;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let crate_dir = std::env::temp_dir().join(format!("typica_cs_bindgen_m11_{nanos}"));
        let src_dir = crate_dir.join("src");
        fs::create_dir_all(&src_dir).unwrap();
        fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname = \"typica_ffi\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        let udl_path = src_dir.join("typica_ffi.udl");
        fs::write(&udl_path, udl).unwrap();
        let utf8_path = Utf8PathBuf::from_path_buf(udl_path).unwrap();

        let loader = BindgenLoader::new(BindgenPaths::default(), GlobalConfig::default());
        let metadata = loader.load_metadata(&utf8_path).unwrap();
        let initial_root = loader
            .load_pipeline_initial_root(&utf8_path, metadata)
            .unwrap();
        let root = general::pipeline("cs").execute(initial_root).unwrap();
        let _ = fs::remove_dir_all(&crate_dir);

        let cs = generate_cs(&root, Some("typica_ffi"));
        assert!(cs.contains(
            "public sealed record FfiWatchReport(ulong EventsReceived, ulong PullsRun, ulong PushesRun, ulong Reconnects, ulong LastSyncedSeq, string StopReason);"
        ));
        assert!(cs.contains("public void UploadBlob(string sha256)"));
        assert!(cs.contains("public byte[] FetchBlob(string sha256, bool pinned)"));
        assert!(cs.contains(
            "public void UploadBlobThumbnail(string sha256, byte[] bytes, string mimeType)"
        ));
        assert!(cs.contains("public byte[]? FetchBlobThumbnail(string sha256)"));
        assert!(cs.contains(
            "public FfiWatchReport WatchSyncOnce(ulong? maxEvents, ulong? timeoutSecs, bool pullOnly)"
        ));
        assert!(cs.contains("internal static class FfiConverterOptionalUInt64"));
        assert!(cs.contains("internal static class FfiConverterOptionalBytes"));
        assert!(cs.contains("internal static class FfiConverterBytes"));
        assert!(cs.contains("internal static class FfiConverterTypeFfiWatchReport"));
        assert!(
            cs.contains("EntryPoint = \"uniffi_typica_ffi_fn_method_typicaworkspace_upload_blob\"")
        );
        assert!(
            cs.contains("EntryPoint = \"uniffi_typica_ffi_fn_method_typicaworkspace_fetch_blob\"")
        );
        assert!(cs.contains(
            "EntryPoint = \"uniffi_typica_ffi_fn_method_typicaworkspace_upload_blob_thumbnail\""
        ));
        assert!(cs.contains(
            "EntryPoint = \"uniffi_typica_ffi_fn_method_typicaworkspace_fetch_blob_thumbnail\""
        ));
        assert!(cs.contains(
            "EntryPoint = \"uniffi_typica_ffi_fn_method_typicaworkspace_watch_sync_once\""
        ));
    }

    #[test]
    fn converts_identifiers_and_escapes_csharp_keywords() {
        assert_eq!(to_pascal_case("watch_sync_once"), "WatchSyncOnce");
        assert_eq!(to_camel_case("pull_only"), "pullOnly");
        assert_eq!(to_camel_case("object"), "@object");
        assert_eq!(cs_type(&Type::Bytes), "byte[]");
        assert_eq!(
            cs_type(&Type::Optional {
                inner_type: Box::new(Type::UInt64)
            }),
            "ulong?"
        );
    }

    #[test]
    fn generates_m13_hybrid_search_graph_and_ai_bindings_from_udl() {
        let udl = r#"
namespace typica_ffi {};

[Error]
enum FfiError {
    "InvalidInput",
    "Sync",
};

enum FfiItemKind {
    "Markdown",
    "Plaintext",
};

enum FfiLinkType {
    "Reference",
    "Embed",
};

enum FfiRemoteSearchMode {
    "Fts",
    "Semantic",
    "Hybrid",
};

enum FfiAiIndexStatus {
    "Disabled",
    "Pending",
    "Indexed",
    "Failed",
};

dictionary FfiGraphNode {
    string id;
    string title;
    FfiItemKind kind;
    string? folder_id;
    boolean pinned;
    i64 updated_at;
    boolean from_vault;
};

dictionary FfiGraphEdge {
    string source;
    string target;
    FfiLinkType link_type;
    string? context_snippet;
};

dictionary FfiGraphSnapshot {
    sequence<FfiGraphNode> nodes;
    sequence<FfiGraphEdge> edges;
};

dictionary FfiRemoteSearchHit {
    string item_id;
    string title;
    FfiItemKind kind;
    string mime_type;
    string? folder_id;
    string snippet;
    f64 score;
    u32? fts_rank;
    u32? vector_rank;
    f64? vector_score;
    sequence<string> tags;
    boolean from_vault;
    i64 created_at;
    i64 updated_at;
};

dictionary FfiRemoteSearchResult {
    string query;
    FfiRemoteSearchMode mode_requested;
    string mode_used;
    boolean degraded;
    u64 total;
    u32 limit;
    u32 offset;
    sequence<FfiRemoteSearchHit> results;
};

dictionary FfiAiIndexStatusResult {
    string item_id;
    FfiAiIndexStatus ai_index_status;
    boolean ai_enabled;
    string? policy_reason;
    u64 revision;
    i64 updated_at;
};

dictionary FfiAiReindexResult {
    string item_id;
    boolean queued;
    FfiAiIndexStatus ai_index_status;
    string? reason;
};

interface TypicaWorkspace {
    [Throws=FfiError]
    FfiGraphSnapshot query_graph(string? folder_id, boolean include_vault);
    [Throws=FfiError]
    FfiGraphSnapshot fetch_remote_graph(string? folder_id);
    [Throws=FfiError]
    FfiRemoteSearchResult remote_search(
        string query,
        FfiRemoteSearchMode mode,
        string? folder_id,
        FfiItemKind? kind,
        u32 limit,
        u32 offset
    );
    [Throws=FfiError]
    FfiAiIndexStatusResult get_ai_index_status(string item_id);
    [Throws=FfiError]
    FfiAiReindexResult trigger_ai_reindex(string item_id);
};
"#;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let crate_dir = std::env::temp_dir().join(format!("typica_cs_bindgen_m13_{nanos}"));
        let src_dir = crate_dir.join("src");
        fs::create_dir_all(&src_dir).unwrap();
        fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname = \"typica_ffi\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        let udl_path = src_dir.join("typica_ffi.udl");
        fs::write(&udl_path, udl).unwrap();
        let utf8_path = Utf8PathBuf::from_path_buf(udl_path).unwrap();

        let loader = BindgenLoader::new(BindgenPaths::default(), GlobalConfig::default());
        let metadata = loader.load_metadata(&utf8_path).unwrap();
        let initial_root = loader
            .load_pipeline_initial_root(&utf8_path, metadata)
            .unwrap();
        let root = general::pipeline("cs").execute(initial_root).unwrap();
        let _ = fs::remove_dir_all(&crate_dir);

        let cs = generate_cs(&root, Some("typica_ffi"));
        assert!(cs.contains("public enum FfiRemoteSearchMode"));
        assert!(cs.contains("public enum FfiAiIndexStatus"));
        assert!(cs.contains(
            "public sealed record FfiGraphNode(string Id, string Title, FfiItemKind Kind, string? FolderId, bool Pinned, long UpdatedAt, bool FromVault);"
        ));
        assert!(cs.contains(
            "public sealed record FfiGraphEdge(string Source, string Target, FfiLinkType LinkType, string? ContextSnippet);"
        ));
        assert!(cs.contains(
            "public sealed record FfiGraphSnapshot(IReadOnlyList<FfiGraphNode> Nodes, IReadOnlyList<FfiGraphEdge> Edges);"
        ));
        assert!(cs.contains(
            "public sealed record FfiRemoteSearchHit(string ItemId, string Title, FfiItemKind Kind, string MimeType, string? FolderId, string Snippet, double Score, uint? FtsRank, uint? VectorRank, double? VectorScore, IReadOnlyList<string> Tags, bool FromVault, long CreatedAt, long UpdatedAt);"
        ));
        assert!(cs.contains(
            "public sealed record FfiRemoteSearchResult(string Query, FfiRemoteSearchMode ModeRequested, string ModeUsed, bool Degraded, ulong Total, uint Limit, uint Offset, IReadOnlyList<FfiRemoteSearchHit> Results);"
        ));
        assert!(cs.contains(
            "public sealed record FfiAiIndexStatusResult(string ItemId, FfiAiIndexStatus AiIndexStatus, bool AiEnabled, string? PolicyReason, ulong Revision, long UpdatedAt);"
        ));
        assert!(cs.contains(
            "public sealed record FfiAiReindexResult(string ItemId, bool Queued, FfiAiIndexStatus AiIndexStatus, string? Reason);"
        ));
        assert!(
            cs.contains("public FfiGraphSnapshot QueryGraph(string? folderId, bool includeVault)")
        );
        assert!(cs.contains("public FfiGraphSnapshot FetchRemoteGraph(string? folderId)"));
        assert!(cs.contains(
            "public FfiRemoteSearchResult RemoteSearch(string query, FfiRemoteSearchMode mode, string? folderId, FfiItemKind? kind, uint limit, uint offset)"
        ));
        assert!(cs.contains("public FfiAiIndexStatusResult GetAiIndexStatus(string itemId)"));
        assert!(cs.contains("public FfiAiReindexResult TriggerAiReindex(string itemId)"));
        assert!(cs.contains("internal static class FfiConverterOptionalUInt32"));
        assert!(cs.contains("internal static class FfiConverterOptionalFloat64"));
        assert!(cs.contains("internal static class FfiConverterOptionalTypeFfiItemKind"));
        assert!(cs.contains("internal static class FfiConverterSequenceTypeFfiGraphNode"));
        assert!(cs.contains("internal static class FfiConverterSequenceTypeFfiRemoteSearchHit"));
        assert!(
            cs.contains("EntryPoint = \"uniffi_typica_ffi_fn_method_typicaworkspace_query_graph\"")
        );
        assert!(cs.contains(
            "EntryPoint = \"uniffi_typica_ffi_fn_method_typicaworkspace_fetch_remote_graph\""
        ));
        assert!(cs.contains(
            "EntryPoint = \"uniffi_typica_ffi_fn_method_typicaworkspace_remote_search\""
        ));
        assert!(cs.contains(
            "EntryPoint = \"uniffi_typica_ffi_fn_method_typicaworkspace_get_ai_index_status\""
        ));
        assert!(cs.contains(
            "EntryPoint = \"uniffi_typica_ffi_fn_method_typicaworkspace_trigger_ai_reindex\""
        ));
    }

    #[test]
    fn generates_m15_config_and_ai_global_policy_bindings_from_udl() {
        let udl = r#"
namespace typica_ffi {};

[Error]
enum FfiError {
    "InvalidInput",
    "Sync",
    "Auth",
    "NotFound",
    "Conflict",
};

dictionary FfiConfigEntry {
    string key;
    string value_json;
    u64 revision;
    i64 updated_at;
};

dictionary FfiAiGlobalPolicy {
    string key;
    boolean enabled;
    boolean configured;
    u64? revision;
    i64? updated_at;
};

interface TypicaWorkspace {
    [Throws=FfiError]
    FfiConfigEntry? get_cached_config(string key);
    [Throws=FfiError]
    sequence<FfiConfigEntry> list_cached_configs(string? prefix);
    [Throws=FfiError]
    FfiAiGlobalPolicy get_cached_ai_global_enabled();
    [Throws=FfiError]
    FfiAiGlobalPolicy set_local_ai_global_enabled(boolean enabled, u64? base_revision);
    [Throws=FfiError]
    FfiConfigEntry? get_remote_config(string key);
    [Throws=FfiError]
    FfiConfigEntry put_remote_config(string key, string value_json, u64? base_revision);
    [Throws=FfiError]
    FfiAiGlobalPolicy get_ai_global_enabled();
    [Throws=FfiError]
    FfiAiGlobalPolicy set_ai_global_enabled(boolean enabled, u64? base_revision);
};
"#;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let crate_dir = std::env::temp_dir().join(format!("typica_cs_bindgen_m15_{nanos}"));
        let src_dir = crate_dir.join("src");
        fs::create_dir_all(&src_dir).unwrap();
        fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname = \"typica_ffi\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        let udl_path = src_dir.join("typica_ffi.udl");
        fs::write(&udl_path, udl).unwrap();
        let utf8_path = Utf8PathBuf::from_path_buf(udl_path).unwrap();

        let loader = BindgenLoader::new(BindgenPaths::default(), GlobalConfig::default());
        let metadata = loader.load_metadata(&utf8_path).unwrap();
        let initial_root = loader
            .load_pipeline_initial_root(&utf8_path, metadata)
            .unwrap();
        let root = general::pipeline("cs").execute(initial_root).unwrap();
        let _ = fs::remove_dir_all(&crate_dir);

        let cs = generate_cs(&root, Some("typica_ffi"));
        assert!(cs.contains("public sealed class Conflict : FfiException"));
        assert!(cs.contains(
            "public sealed record FfiConfigEntry(string Key, string ValueJson, ulong Revision, long UpdatedAt);"
        ));
        assert!(cs.contains(
            "public sealed record FfiAiGlobalPolicy(string Key, bool Enabled, bool Configured, ulong? Revision, long? UpdatedAt);"
        ));
        assert!(cs.contains("public FfiConfigEntry? GetCachedConfig(string key)"));
        assert!(
            cs.contains("public IReadOnlyList<FfiConfigEntry> ListCachedConfigs(string? prefix)")
        );
        assert!(cs.contains("public FfiAiGlobalPolicy GetCachedAiGlobalEnabled()"));
        assert!(cs.contains(
            "public FfiAiGlobalPolicy SetLocalAiGlobalEnabled(bool enabled, ulong? baseRevision)"
        ));
        assert!(cs.contains("public FfiConfigEntry? GetRemoteConfig(string key)"));
        assert!(cs.contains(
            "public FfiConfigEntry PutRemoteConfig(string key, string valueJson, ulong? baseRevision)"
        ));
        assert!(cs.contains("public FfiAiGlobalPolicy GetAiGlobalEnabled()"));
        assert!(cs.contains(
            "public FfiAiGlobalPolicy SetAiGlobalEnabled(bool enabled, ulong? baseRevision)"
        ));
        assert!(cs.contains("internal static class FfiConverterOptionalString"));
        assert!(cs.contains("internal static class FfiConverterOptionalUInt64"));
        assert!(cs.contains("internal static class FfiConverterOptionalInt64"));
        assert!(cs.contains("internal static class FfiConverterOptionalTypeFfiConfigEntry"));
        assert!(cs.contains("internal static class FfiConverterSequenceTypeFfiConfigEntry"));
        assert!(cs.contains("internal static class FfiConverterTypeFfiConfigEntry"));
        assert!(cs.contains("internal static class FfiConverterTypeFfiAiGlobalPolicy"));
        assert!(cs.contains(
            "EntryPoint = \"uniffi_typica_ffi_fn_method_typicaworkspace_get_cached_config\""
        ));
        assert!(cs.contains(
            "EntryPoint = \"uniffi_typica_ffi_fn_method_typicaworkspace_list_cached_configs\""
        ));
        assert!(cs.contains(
            "EntryPoint = \"uniffi_typica_ffi_fn_method_typicaworkspace_get_cached_ai_global_enabled\""
        ));
        assert!(cs.contains(
            "EntryPoint = \"uniffi_typica_ffi_fn_method_typicaworkspace_set_local_ai_global_enabled\""
        ));
        assert!(cs.contains(
            "EntryPoint = \"uniffi_typica_ffi_fn_method_typicaworkspace_get_remote_config\""
        ));
        assert!(cs.contains(
            "EntryPoint = \"uniffi_typica_ffi_fn_method_typicaworkspace_put_remote_config\""
        ));
        assert!(cs.contains(
            "EntryPoint = \"uniffi_typica_ffi_fn_method_typicaworkspace_get_ai_global_enabled\""
        ));
        assert!(cs.contains(
            "EntryPoint = \"uniffi_typica_ffi_fn_method_typicaworkspace_set_ai_global_enabled\""
        ));
    }

    #[test]
    fn generates_remote_keymap_approval_bindings_from_udl() {
        let udl = r#"
namespace typica_ffi {
    [Throws=FfiError]
    void validate_remote_keymap_overrides_json(string json, boolean locally_approved);
    [Throws=FfiError]
    sequence<string> list_sensitive_remote_keymap_commands(string json);
};

[Error]
enum FfiError {
    "InvalidInput",
};

interface FfiKeymapEngine {
    [Throws=FfiError]
    void set_overrides_json(string json);
    [Throws=FfiError]
    void set_remote_overrides_json(string json, boolean locally_approved);
};
"#;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let crate_dir = std::env::temp_dir().join(format!("typica_cs_bindgen_keymap_{nanos}"));
        let src_dir = crate_dir.join("src");
        fs::create_dir_all(&src_dir).unwrap();
        fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname = \"typica_ffi\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        let udl_path = src_dir.join("typica_ffi.udl");
        fs::write(&udl_path, udl).unwrap();
        let utf8_path = Utf8PathBuf::from_path_buf(udl_path).unwrap();

        let loader = BindgenLoader::new(BindgenPaths::default(), GlobalConfig::default());
        let metadata = loader.load_metadata(&utf8_path).unwrap();
        let initial_root = loader
            .load_pipeline_initial_root(&utf8_path, metadata)
            .unwrap();
        let root = general::pipeline("cs").execute(initial_root).unwrap();
        let _ = fs::remove_dir_all(&crate_dir);

        let cs = generate_cs(&root, Some("typica_ffi"));
        assert!(cs.contains("public void SetOverridesJson(string json)"));
        assert!(
            cs.contains("public void SetRemoteOverridesJson(string json, bool locallyApproved)")
        );
        assert!(
            cs.contains("public static void ValidateRemoteKeymapOverridesJson(string json, bool locallyApproved)")
        );
        assert!(cs.contains(
            "public static IReadOnlyList<string> ListSensitiveRemoteKeymapCommands(string json)"
        ));
        assert!(cs.contains("internal static class FfiConverterSequenceString"));
        assert!(cs.contains(
            "EntryPoint = \"uniffi_typica_ffi_fn_method_ffikeymapengine_set_remote_overrides_json\""
        ));
        assert!(cs.contains(
            "EntryPoint = \"uniffi_typica_ffi_fn_func_validate_remote_keymap_overrides_json\""
        ));
        assert!(cs.contains(
            "EntryPoint = \"uniffi_typica_ffi_fn_func_list_sensitive_remote_keymap_commands\""
        ));
    }

    #[test]
    fn generates_m22_item_export_bindings_from_udl() {
        let udl = r#"
namespace typica_ffi {};

[Error]
enum FfiError {
    "NotFound",
    "VaultLocked",
    "InvalidInput",
};

enum FfiExportFormat {
    "Markdown",
    "Raw",
    "Json",
};

dictionary FfiExportedItem {
    string filename;
    string mime_type;
    bytes bytes;
    string? text_preview;
};

interface TypicaWorkspace {
    [Throws=FfiError]
    FfiExportedItem export_item(string item_id, FfiExportFormat format);
};
"#;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let crate_dir = std::env::temp_dir().join(format!("typica_cs_bindgen_m22_{nanos}"));
        let src_dir = crate_dir.join("src");
        fs::create_dir_all(&src_dir).unwrap();
        fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname = \"typica_ffi\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        let udl_path = src_dir.join("typica_ffi.udl");
        fs::write(&udl_path, udl).unwrap();
        let utf8_path = Utf8PathBuf::from_path_buf(udl_path).unwrap();

        let loader = BindgenLoader::new(BindgenPaths::default(), GlobalConfig::default());
        let metadata = loader.load_metadata(&utf8_path).unwrap();
        let initial_root = loader
            .load_pipeline_initial_root(&utf8_path, metadata)
            .unwrap();
        let root = general::pipeline("cs").execute(initial_root).unwrap();
        let _ = fs::remove_dir_all(&crate_dir);

        let cs = generate_cs(&root, Some("typica_ffi"));
        assert!(cs.contains("public enum FfiExportFormat"));
        assert!(cs.contains("Markdown = 1,"));
        assert!(cs.contains("Raw = 2,"));
        assert!(cs.contains("Json = 3,"));
        assert!(cs.contains(
            "public sealed record FfiExportedItem(string Filename, string MimeType, byte[] Bytes, string? TextPreview);"
        ));
        assert!(
            cs.contains("public FfiExportedItem ExportItem(string itemId, FfiExportFormat format)")
        );
        assert!(cs.contains("internal static class FfiConverterTypeFfiExportFormat"));
        assert!(cs.contains("internal static class FfiConverterTypeFfiExportedItem"));
        assert!(cs.contains("internal static class FfiConverterBytes"));
        assert!(cs.contains("internal static class FfiConverterOptionalString"));
        assert!(
            cs.contains("EntryPoint = \"uniffi_typica_ffi_fn_method_typicaworkspace_export_item\"")
        );
    }
}
