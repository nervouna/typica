using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;

namespace Typica.Core.Security;

public static class Base64UrlCodec
{
    public static string Encode(ReadOnlySpan<byte> bytes)
    {
        var base64 = Convert.ToBase64String(bytes);
        return base64.TrimEnd('=').Replace('+', '-').Replace('/', '_');
    }

    public static string Encode(byte[] bytes)
    {
        ArgumentNullException.ThrowIfNull(bytes);
        return Encode(bytes.AsSpan());
    }

    public static bool TryDecode(string? input, out byte[] decoded)
    {
        decoded = [];
        if (string.IsNullOrWhiteSpace(input))
        {
            return false;
        }
        var padded = input.Trim().Replace('-', '+').Replace('_', '/');
        var mod = padded.Length % 4;
        if (mod == 1)
        {
            return false;
        }
        if (mod == 2)
        {
            padded += "==";
        }
        else if (mod == 3)
        {
            padded += "=";
        }

        try
        {
            decoded = Convert.FromBase64String(padded);
            return true;
        }
        catch (FormatException)
        {
            return false;
        }
    }

    public static byte[] DecodeOrThrow(string input)
    {
        if (!TryDecode(input, out var decoded))
        {
            throw new FormatException("Invalid base64url string.");
        }
        return decoded;
    }
}

public sealed record PasskeyRegistrationChallenge(
    string ChallengeId,
    string RpId,
    string Origin,
    byte[] Challenge,
    byte[] UserId,
    string UserName,
    string? DisplayName = null,
    IReadOnlyList<byte[]>? ExcludeCredentialIds = null);

public sealed record PasskeyAssertionChallenge(
    string ChallengeId,
    string RpId,
    string Origin,
    byte[] Challenge,
    IReadOnlyList<byte[]> AllowCredentialIds);

public sealed record PasskeyRegistrationCredential(
    byte[] CredentialId,
    byte[] ClientDataJson,
    byte[] AttestationObject,
    IReadOnlyList<string>? Transports = null);

public sealed record PasskeyAssertionCredential(
    byte[] CredentialId,
    byte[] ClientDataJson,
    byte[] AuthenticatorData,
    byte[] Signature,
    byte[]? UserHandle);

public interface IWebAuthnProvider
{
    Task<bool> IsPlatformAuthenticatorAvailableAsync(CancellationToken cancellationToken = default);

    Task<PasskeyRegistrationCredential> MakeCredentialAsync(
        PasskeyRegistrationChallenge challenge,
        CancellationToken cancellationToken = default);

    Task<PasskeyAssertionCredential> GetAssertionAsync(
        PasskeyAssertionChallenge challenge,
        CancellationToken cancellationToken = default);
}

public sealed class WindowsWebAuthnProvider : IWebAuthnProvider
{
    private const uint WebAuthnRpEntityVersion1 = 1;
    private const uint WebAuthnUserEntityVersion1 = 1;
    private const uint WebAuthnCoseParamVersion1 = 1;
    private const uint WebAuthnClientDataVersion1 = 1;
    private const uint WebAuthnCredentialExVersion1 = 1;
    private const uint WebAuthnMakeOptionsVersion1 = 1;
    private const uint WebAuthnGetOptionsVersion1 = 1;
    private const int CoseAlgEs256 = -7;
    private const int CoseAlgRs256 = -257;
    private const uint AuthenticatorAttachmentAny = 0;
    private const uint UserVerificationPreferred = 2;
    private const uint AttestationConveyanceNone = 1;
    private const uint CredentialFlagsNone = 0;
    private const uint EnterpriseAttestationNone = 0;

    private readonly Func<IntPtr> _windowHandleProvider;

    public WindowsWebAuthnProvider(Func<IntPtr>? windowHandleProvider = null)
    {
        _windowHandleProvider = windowHandleProvider ?? (() => GetActiveOrConsoleWindow());
    }

    public Task<bool> IsPlatformAuthenticatorAvailableAsync(CancellationToken cancellationToken = default)
    {
        if (!OperatingSystem.IsWindows())
        {
            return Task.FromResult(false);
        }

        try
        {
            var hr = WebAuthNIsUserVerifyingPlatformAuthenticatorAvailable(out var available);
            return Task.FromResult(hr == 0 && available != 0);
        }
        catch (DllNotFoundException)
        {
            return Task.FromResult(false);
        }
        catch (EntryPointNotFoundException)
        {
            return Task.FromResult(false);
        }
    }

    public Task<PasskeyRegistrationCredential> MakeCredentialAsync(
        PasskeyRegistrationChallenge challenge,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(challenge);
        EnsureWindowsSupported();
        cancellationToken.ThrowIfCancellationRequested();

        var clientDataJson = BuildClientDataJson("webauthn.create", challenge.Challenge, challenge.Origin);
        var allocations = new List<IntPtr>();
        var credentialAttestationPtr = IntPtr.Zero;

        try
        {
            var hwnd = _windowHandleProvider();
            var rpInfo = new WEBAUTHN_RP_ENTITY_INFORMATION
            {
                dwVersion = WebAuthnRpEntityVersion1,
                pwszId = AllocUnicode(challenge.RpId, allocations),
                pwszName = AllocUnicode("Typica", allocations),
                pwszIcon = IntPtr.Zero
            };

            var userInfo = new WEBAUTHN_USER_ENTITY_INFORMATION
            {
                dwVersion = WebAuthnUserEntityVersion1,
                cbId = (uint)challenge.UserId.Length,
                pbId = AllocBytes(challenge.UserId, allocations),
                pwszName = AllocUnicode(challenge.UserName, allocations),
                pwszIcon = IntPtr.Zero,
                pwszDisplayName = AllocUnicode(challenge.DisplayName ?? challenge.UserName, allocations)
            };

            var coseParams = new[]
            {
                new WEBAUTHN_COSE_CREDENTIAL_PARAMETER
                {
                    dwVersion = WebAuthnCoseParamVersion1,
                    pwszCredentialType = AllocUnicode("public-key", allocations),
                    lAlg = CoseAlgEs256
                },
                new WEBAUTHN_COSE_CREDENTIAL_PARAMETER
                {
                    dwVersion = WebAuthnCoseParamVersion1,
                    pwszCredentialType = AllocUnicode("public-key", allocations),
                    lAlg = CoseAlgRs256
                }
            };
            var coseArrayPtr = AllocStructArray(coseParams, allocations);
            var coseList = new WEBAUTHN_COSE_CREDENTIAL_PARAMETERS
            {
                cCredentialParameters = (uint)coseParams.Length,
                pCredentialParameters = coseArrayPtr
            };

            var clientData = new WEBAUTHN_CLIENT_DATA
            {
                dwVersion = WebAuthnClientDataVersion1,
                cbClientDataJSON = (uint)clientDataJson.Length,
                pbClientDataJSON = AllocBytes(clientDataJson, allocations),
                pwszHashAlgId = AllocUnicode("SHA-256", allocations)
            };

            var excludeCredentials = BuildLegacyCredentialList(challenge.ExcludeCredentialIds, allocations);
            var options = new WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS
            {
                dwVersion = WebAuthnMakeOptionsVersion1,
                dwTimeoutMilliseconds = 60_000,
                CredentialList = excludeCredentials,
                Extensions = default,
                dwAuthenticatorAttachment = AuthenticatorAttachmentAny,
                bRequireResidentKey = 1,
                dwUserVerificationRequirement = UserVerificationPreferred,
                dwAttestationConveyancePreference = AttestationConveyanceNone,
                dwFlags = CredentialFlagsNone,
                pCancellationId = IntPtr.Zero,
                pExcludeCredentialList = IntPtr.Zero,
                dwEnterpriseAttestation = EnterpriseAttestationNone,
                dwLargeBlobSupport = 0,
                bPreferResidentKey = 1
            };

            var hr = WebAuthNAuthenticatorMakeCredential(
                hwnd,
                ref rpInfo,
                ref userInfo,
                ref coseList,
                ref clientData,
                ref options,
                out credentialAttestationPtr);

            if (hr != 0 || credentialAttestationPtr == IntPtr.Zero)
            {
                throw new AuthFlowException(
                    AuthErrorKind.WebAuthnFailed,
                    $"Windows WebAuthn MakeCredential failed with HRESULT 0x{hr:X8}.");
            }

            var native = Marshal.PtrToStructure<WEBAUTHN_CREDENTIAL_ATTESTATION_V1>(credentialAttestationPtr);
            var credId = ReadBytes(native.pbCredentialId, native.cbCredentialId);
            var attestationObj = ReadBytes(native.pbAttestationObject, native.cbAttestationObject);
            return Task.FromResult(new PasskeyRegistrationCredential(credId, clientDataJson, attestationObj, ["internal"]));
        }
        catch (DllNotFoundException ex)
        {
            throw new AuthFlowException(AuthErrorKind.WebAuthnUnavailable, $"webauthn.dll not available: {ex.Message}");
        }
        finally
        {
            if (credentialAttestationPtr != IntPtr.Zero)
            {
                WebAuthNFreeCredentialAttestation(credentialAttestationPtr);
            }
            FreeAll(allocations);
        }
    }

    public Task<PasskeyAssertionCredential> GetAssertionAsync(
        PasskeyAssertionChallenge challenge,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(challenge);
        EnsureWindowsSupported();
        cancellationToken.ThrowIfCancellationRequested();

        var clientDataJson = BuildClientDataJson("webauthn.get", challenge.Challenge, challenge.Origin);
        var allocations = new List<IntPtr>();
        var assertionPtr = IntPtr.Zero;

        try
        {
            var hwnd = _windowHandleProvider();
            var clientData = new WEBAUTHN_CLIENT_DATA
            {
                dwVersion = WebAuthnClientDataVersion1,
                cbClientDataJSON = (uint)clientDataJson.Length,
                pbClientDataJSON = AllocBytes(clientDataJson, allocations),
                pwszHashAlgId = AllocUnicode("SHA-256", allocations)
            };

            var allowCredentials = BuildLegacyCredentialList(challenge.AllowCredentialIds, allocations);
            var options = new WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS
            {
                dwVersion = WebAuthnGetOptionsVersion1,
                dwTimeoutMilliseconds = 60_000,
                CredentialList = allowCredentials,
                Extensions = default,
                dwAuthenticatorAttachment = AuthenticatorAttachmentAny,
                dwUserVerificationRequirement = UserVerificationPreferred,
                dwFlags = CredentialFlagsNone,
                pwszU2fAppId = IntPtr.Zero,
                pbU2fAppId = IntPtr.Zero,
                pCancellationId = IntPtr.Zero,
                pAllowCredentialList = IntPtr.Zero
            };

            var hr = WebAuthNAuthenticatorGetAssertion(
                hwnd,
                challenge.RpId,
                ref clientData,
                ref options,
                out assertionPtr);

            if (hr != 0 || assertionPtr == IntPtr.Zero)
            {
                throw new AuthFlowException(
                    AuthErrorKind.WebAuthnFailed,
                    $"Windows WebAuthn GetAssertion failed with HRESULT 0x{hr:X8}.");
            }

            var nativeV1 = Marshal.PtrToStructure<WEBAUTHN_ASSERTION_V1>(assertionPtr);
            var cred = nativeV1.Credential;
            var credId = ReadBytes(cred.pbId, cred.cbId);
            var authData = ReadBytes(nativeV1.pbAuthenticatorData, nativeV1.cbAuthenticatorData);
            var signature = ReadBytes(nativeV1.pbSignature, nativeV1.cbSignature);

            byte[]? userHandle = null;
            if (nativeV1.dwVersion >= 2)
            {
                var nativeV2 = Marshal.PtrToStructure<WEBAUTHN_ASSERTION_V2>(assertionPtr);
                if (nativeV2.pbUserId != IntPtr.Zero && nativeV2.cbUserId > 0)
                {
                    userHandle = ReadBytes(nativeV2.pbUserId, nativeV2.cbUserId);
                }
            }

            return Task.FromResult(new PasskeyAssertionCredential(
                credId,
                clientDataJson,
                authData,
                signature,
                userHandle));
        }
        catch (DllNotFoundException ex)
        {
            throw new AuthFlowException(AuthErrorKind.WebAuthnUnavailable, $"webauthn.dll not available: {ex.Message}");
        }
        finally
        {
            if (assertionPtr != IntPtr.Zero)
            {
                WebAuthNFreeAssertion(assertionPtr);
            }
            FreeAll(allocations);
        }
    }

    private static void EnsureWindowsSupported()
    {
        if (!OperatingSystem.IsWindows())
        {
            throw new AuthFlowException(
                AuthErrorKind.WebAuthnUnavailable,
                "Windows WebAuthn API is only available on Windows.");
        }
    }

    private static byte[] BuildClientDataJson(string type, byte[] challenge, string origin)
    {
        var json = JsonSerializer.Serialize(new
        {
            type,
            challenge = Base64UrlCodec.Encode(challenge),
            origin,
            crossOrigin = false
        });
        return Encoding.UTF8.GetBytes(json);
    }

    private static WEBAUTHN_CREDENTIALS BuildLegacyCredentialList(
        IReadOnlyList<byte[]>? credentialIds,
        List<IntPtr> allocations)
    {
        if (credentialIds is null || credentialIds.Count == 0)
        {
            return default;
        }

        var items = new WEBAUTHN_CREDENTIAL[credentialIds.Count];
        for (var i = 0; i < credentialIds.Count; i++)
        {
            var idBytes = credentialIds[i];
            items[i] = new WEBAUTHN_CREDENTIAL
            {
                dwVersion = WebAuthnRpEntityVersion1,
                cbId = (uint)idBytes.Length,
                pbId = AllocBytes(idBytes, allocations),
                pwszCredentialType = AllocUnicode("public-key", allocations)
            };
        }

        return new WEBAUTHN_CREDENTIALS
        {
            cCredentials = (uint)items.Length,
            pCredentials = AllocStructArray(items, allocations)
        };
    }

    private static IntPtr AllocUnicode(string value, List<IntPtr> allocations)
    {
        var ptr = Marshal.StringToHGlobalUni(value);
        allocations.Add(ptr);
        return ptr;
    }

    private static IntPtr AllocBytes(byte[] bytes, List<IntPtr> allocations)
    {
        if (bytes.Length == 0)
        {
            return IntPtr.Zero;
        }
        var ptr = Marshal.AllocHGlobal(bytes.Length);
        Marshal.Copy(bytes, 0, ptr, bytes.Length);
        allocations.Add(ptr);
        return ptr;
    }

    private static IntPtr AllocStruct<T>(T value, List<IntPtr> allocations) where T : struct
    {
        var size = Marshal.SizeOf<T>();
        var ptr = Marshal.AllocHGlobal(size);
        Marshal.StructureToPtr(value, ptr, fDeleteOld: false);
        allocations.Add(ptr);
        return ptr;
    }

    private static IntPtr AllocStructArray<T>(T[] items, List<IntPtr> allocations) where T : struct
    {
        var elemSize = Marshal.SizeOf<T>();
        var ptr = Marshal.AllocHGlobal(elemSize * items.Length);
        allocations.Add(ptr);
        for (var i = 0; i < items.Length; i++)
        {
            Marshal.StructureToPtr(items[i], IntPtr.Add(ptr, i * elemSize), fDeleteOld: false);
        }
        return ptr;
    }

    private static IntPtr AllocPointerArray(IntPtr[] pointers, List<IntPtr> allocations)
    {
        var ptr = Marshal.AllocHGlobal(IntPtr.Size * pointers.Length);
        allocations.Add(ptr);
        for (var i = 0; i < pointers.Length; i++)
        {
            Marshal.WriteIntPtr(ptr, i * IntPtr.Size, pointers[i]);
        }
        return ptr;
    }

    private static byte[] ReadBytes(IntPtr ptr, uint count)
    {
        if (ptr == IntPtr.Zero || count == 0)
        {
            return [];
        }
        var buf = new byte[count];
        Marshal.Copy(ptr, buf, 0, (int)count);
        return buf;
    }

    private static void FreeAll(List<IntPtr> allocations)
    {
        for (var i = allocations.Count - 1; i >= 0; i--)
        {
            if (allocations[i] != IntPtr.Zero)
            {
                Marshal.FreeHGlobal(allocations[i]);
            }
        }
        allocations.Clear();
    }

    private static IntPtr GetActiveOrConsoleWindow()
    {
        if (!OperatingSystem.IsWindows())
        {
            return IntPtr.Zero;
        }
        var fg = GetForegroundWindow();
        return fg != IntPtr.Zero ? fg : GetConsoleWindow();
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct WEBAUTHN_RP_ENTITY_INFORMATION
    {
        public uint dwVersion;
        public IntPtr pwszId;
        public IntPtr pwszName;
        public IntPtr pwszIcon;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct WEBAUTHN_USER_ENTITY_INFORMATION
    {
        public uint dwVersion;
        public uint cbId;
        public IntPtr pbId;
        public IntPtr pwszName;
        public IntPtr pwszIcon;
        public IntPtr pwszDisplayName;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct WEBAUTHN_CLIENT_DATA
    {
        public uint dwVersion;
        public uint cbClientDataJSON;
        public IntPtr pbClientDataJSON;
        public IntPtr pwszHashAlgId;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct WEBAUTHN_COSE_CREDENTIAL_PARAMETER
    {
        public uint dwVersion;
        public IntPtr pwszCredentialType;
        public int lAlg;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct WEBAUTHN_COSE_CREDENTIAL_PARAMETERS
    {
        public uint cCredentialParameters;
        public IntPtr pCredentialParameters;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct WEBAUTHN_CREDENTIAL
    {
        public uint dwVersion;
        public uint cbId;
        public IntPtr pbId;
        public IntPtr pwszCredentialType;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct WEBAUTHN_CREDENTIALS
    {
        public uint cCredentials;
        public IntPtr pCredentials;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct WEBAUTHN_CREDENTIAL_EX
    {
        public uint dwVersion;
        public uint cbId;
        public IntPtr pbId;
        public IntPtr pwszCredentialType;
        public uint dwTransports;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct WEBAUTHN_CREDENTIAL_LIST
    {
        public uint cCredentials;
        public IntPtr ppCredentials;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct WEBAUTHN_EXTENSIONS
    {
        public uint cExtensions;
        public IntPtr pExtensions;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS
    {
        public uint dwVersion;
        public uint dwTimeoutMilliseconds;
        public WEBAUTHN_CREDENTIALS CredentialList;
        public WEBAUTHN_EXTENSIONS Extensions;
        public uint dwAuthenticatorAttachment;
        public int bRequireResidentKey;
        public uint dwUserVerificationRequirement;
        public uint dwAttestationConveyancePreference;
        public uint dwFlags;
        public IntPtr pCancellationId;
        public IntPtr pExcludeCredentialList;
        public uint dwEnterpriseAttestation;
        public uint dwLargeBlobSupport;
        public int bPreferResidentKey;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS
    {
        public uint dwVersion;
        public uint dwTimeoutMilliseconds;
        public WEBAUTHN_CREDENTIALS CredentialList;
        public WEBAUTHN_EXTENSIONS Extensions;
        public uint dwAuthenticatorAttachment;
        public uint dwUserVerificationRequirement;
        public uint dwFlags;
        public IntPtr pwszU2fAppId;
        public IntPtr pbU2fAppId;
        public IntPtr pCancellationId;
        public IntPtr pAllowCredentialList;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct WEBAUTHN_CREDENTIAL_ATTESTATION_V1
    {
        public uint dwVersion;
        public IntPtr pwszFormatType;
        public uint cbAuthenticatorData;
        public IntPtr pbAuthenticatorData;
        public uint cbAttestation;
        public IntPtr pbAttestation;
        public uint dwAttestationDecodeType;
        public IntPtr pvAttestationDecode;
        public uint cbAttestationObject;
        public IntPtr pbAttestationObject;
        public uint cbCredentialId;
        public IntPtr pbCredentialId;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct WEBAUTHN_ASSERTION_V1
    {
        public uint dwVersion;
        public uint cbAuthenticatorData;
        public IntPtr pbAuthenticatorData;
        public uint cbSignature;
        public IntPtr pbSignature;
        public WEBAUTHN_CREDENTIAL Credential;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct WEBAUTHN_ASSERTION_V2
    {
        public uint dwVersion;
        public uint cbAuthenticatorData;
        public IntPtr pbAuthenticatorData;
        public uint cbSignature;
        public IntPtr pbSignature;
        public WEBAUTHN_CREDENTIAL Credential;
        public uint cbUserId;
        public IntPtr pbUserId;
    }

    [DllImport("webauthn.dll", ExactSpelling = true)]
    private static extern int WebAuthNIsUserVerifyingPlatformAuthenticatorAvailable(out int isUserVerifyingPlatformAuthenticatorAvailable);

    [DllImport("webauthn.dll", ExactSpelling = true)]
    private static extern int WebAuthNAuthenticatorMakeCredential(
        IntPtr hWnd,
        ref WEBAUTHN_RP_ENTITY_INFORMATION pRpInformation,
        ref WEBAUTHN_USER_ENTITY_INFORMATION pUserInformation,
        ref WEBAUTHN_COSE_CREDENTIAL_PARAMETERS pPubKeyCredParams,
        ref WEBAUTHN_CLIENT_DATA pWebAuthNClientData,
        ref WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS pWebAuthNMakeCredentialOptions,
        out IntPtr ppWebAuthNCredentialAttestation);

    [DllImport("webauthn.dll", ExactSpelling = true, CharSet = CharSet.Unicode)]
    private static extern int WebAuthNAuthenticatorGetAssertion(
        IntPtr hWnd,
        string pwszRpId,
        ref WEBAUTHN_CLIENT_DATA pWebAuthNClientData,
        ref WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS pWebAuthNGetAssertionOptions,
        out IntPtr ppWebAuthNAssertion);

    [DllImport("webauthn.dll", ExactSpelling = true)]
    private static extern void WebAuthNFreeCredentialAttestation(IntPtr pWebAuthNCredentialAttestation);

    [DllImport("webauthn.dll", ExactSpelling = true)]
    private static extern void WebAuthNFreeAssertion(IntPtr pWebAuthNAssertion);

    [DllImport("user32.dll")]
    private static extern IntPtr GetForegroundWindow();

    [DllImport("kernel32.dll")]
    private static extern IntPtr GetConsoleWindow();
}

public sealed class PasskeyCoordinator
{
    private readonly TypicaAuthApiClient _authClient;
    private readonly IWebAuthnProvider _webAuthn;

    public PasskeyCoordinator(TypicaAuthApiClient authClient, IWebAuthnProvider? webAuthn = null)
    {
        _authClient = authClient ?? throw new ArgumentNullException(nameof(authClient));
        _webAuthn = webAuthn ?? new WindowsWebAuthnProvider();
    }

    public Task<bool> IsPasskeySupportedAsync(CancellationToken cancellationToken = default) =>
        _webAuthn.IsPlatformAuthenticatorAvailableAsync(cancellationToken);

    public async Task<PasskeyRegistrationVerifyResponse> RegisterAsync(
        string endpointUrl,
        string bearerToken,
        string? deviceName = "Windows Hello",
        CancellationToken cancellationToken = default)
    {
        if (!await _webAuthn.IsPlatformAuthenticatorAvailableAsync(cancellationToken).ConfigureAwait(false))
        {
            throw new AuthFlowException(
                AuthErrorKind.WebAuthnUnavailable,
                "Platform passkey authenticator is unavailable on this device.");
        }

        var challenge = await _authClient.GetPasskeyRegistrationOptionsAsync(
            endpointUrl,
            bearerToken,
            cancellationToken).ConfigureAwait(false);

        var credential = await _webAuthn.MakeCredentialAsync(challenge, cancellationToken).ConfigureAwait(false);

        return await _authClient.VerifyPasskeyRegistrationAsync(
            endpointUrl,
            bearerToken,
            challenge.ChallengeId,
            deviceName,
            credential,
            cancellationToken).ConfigureAwait(false);
    }

    public async Task<PasskeyLoginVerifyResponse> AuthenticateAsync(
        string endpointUrl,
        CancellationToken cancellationToken = default)
    {
        if (!await _webAuthn.IsPlatformAuthenticatorAvailableAsync(cancellationToken).ConfigureAwait(false))
        {
            throw new AuthFlowException(
                AuthErrorKind.WebAuthnUnavailable,
                "Platform passkey authenticator is unavailable on this device.");
        }

        var challenge = await _authClient.GetPasskeyLoginOptionsAsync(
            endpointUrl,
            cancellationToken).ConfigureAwait(false);

        var assertion = await _webAuthn.GetAssertionAsync(challenge, cancellationToken).ConfigureAwait(false);

        return await _authClient.VerifyPasskeyLoginAsync(
            endpointUrl,
            challenge.ChallengeId,
            assertion,
            cancellationToken).ConfigureAwait(false);
    }
}
