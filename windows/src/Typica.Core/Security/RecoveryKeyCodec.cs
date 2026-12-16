using System.Security.Cryptography;
using System.Text;

namespace Typica.Core.Security;

public static class RecoveryKeyCodec
{
    public const int KeyLengthBytes = 32;
    private const string Base32Alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

    public static byte[] Parse(string input)
    {
        if (string.IsNullOrWhiteSpace(input))
        {
            throw new ArgumentException("Recovery key must not be empty.", nameof(input));
        }

        var trimmed = input.Trim();
        var tokens = trimmed.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries);
        if (tokens.Length > 1 || trimmed.Any(char.IsWhiteSpace))
        {
            return ParseMnemonicTokens(tokens);
        }

        return ParseBase32(trimmed);
    }

    public static string ToMnemonic(ReadOnlySpan<byte> keyBytes)
    {
        if (keyBytes.Length != KeyLengthBytes)
        {
            throw new ArgumentException($"Recovery key must be {KeyLengthBytes} bytes.", nameof(keyBytes));
        }

        var checksum = SHA256.HashData(keyBytes)[0];
        var words = new string[24];
        var bitOffset = 0;

        for (var w = 0; w < 24; w++)
        {
            var index = 0;
            for (var b = 0; b < 11; b++)
            {
                var pos = bitOffset + b;
                var byteIndex = pos / 8;
                var bitInByte = 7 - (pos % 8);
                var sourceByte = byteIndex < KeyLengthBytes ? keyBytes[byteIndex] : checksum;
                var bit = (sourceByte >> bitInByte) & 1;
                index = (index << 1) | bit;
            }
            words[w] = Bip39EnglishWordlist.Words[index];
            bitOffset += 11;
        }

        return string.Join(' ', words);
    }

    public static string ToBase32(ReadOnlySpan<byte> keyBytes)
    {
        if (keyBytes.Length != KeyLengthBytes)
        {
            throw new ArgumentException($"Recovery key must be {KeyLengthBytes} bytes.", nameof(keyBytes));
        }

        var sb = new StringBuilder(52);
        var buffer = 0;
        var bitsLeft = 0;

        for (var i = 0; i < keyBytes.Length; i++)
        {
            buffer = (buffer << 8) | keyBytes[i];
            bitsLeft += 8;
            while (bitsLeft >= 5)
            {
                var idx = (buffer >> (bitsLeft - 5)) & 0x1F;
                sb.Append(Base32Alphabet[idx]);
                bitsLeft -= 5;
            }
        }

        if (bitsLeft > 0)
        {
            var idx = (buffer << (5 - bitsLeft)) & 0x1F;
            sb.Append(Base32Alphabet[idx]);
        }

        return sb.ToString();
    }

    public static string ToBase32Grouped(ReadOnlySpan<byte> keyBytes)
    {
        var raw = ToBase32(keyBytes);
        var sb = new StringBuilder(raw.Length + raw.Length / 4);
        for (var i = 0; i < raw.Length; i++)
        {
            if (i > 0 && i % 4 == 0)
            {
                sb.Append('-');
            }
            sb.Append(raw[i]);
        }
        return sb.ToString();
    }

    private static byte[] ParseMnemonicTokens(string[] tokens)
    {
        if (tokens.Length != 24)
        {
            throw new ArgumentException($"Expected 24 mnemonic words, got {tokens.Length}.");
        }

        var totalBytes = new byte[KeyLengthBytes + 1];
        var bitOffset = 0;

        for (var w = 0; w < 24; w++)
        {
            var normalized = tokens[w].Trim().ToLowerInvariant();
            if (!Bip39EnglishWordlist.TryGetIndex(normalized, out var wordIndex))
            {
                CryptographicOperations.ZeroMemory(totalBytes);
                throw new ArgumentException($"Unknown BIP-39 word at position {w + 1}.");
            }

            for (var b = 0; b < 11; b++)
            {
                var bit = (wordIndex >> (10 - b)) & 1;
                if (bit != 0)
                {
                    var pos = bitOffset + b;
                    totalBytes[pos / 8] |= (byte)(1 << (7 - (pos % 8)));
                }
            }
            bitOffset += 11;
        }

        var entropy = new byte[KeyLengthBytes];
        Buffer.BlockCopy(totalBytes, 0, entropy, 0, KeyLengthBytes);
        var actualChecksum = totalBytes[KeyLengthBytes];
        CryptographicOperations.ZeroMemory(totalBytes);

        var expectedChecksum = SHA256.HashData(entropy)[0];
        if (actualChecksum != expectedChecksum)
        {
            CryptographicOperations.ZeroMemory(entropy);
            throw new ArgumentException("Invalid BIP-39 recovery key checksum.");
        }

        return entropy;
    }

    private static byte[] ParseBase32(string input)
    {
        var sb = new StringBuilder(input.Length);
        foreach (var ch in input)
        {
            if (ch == '-' || char.IsWhiteSpace(ch))
            {
                continue;
            }
            var upper = char.ToUpperInvariant(ch);
            var val = Base32Alphabet.IndexOf(upper);
            if (val < 0)
            {
                throw new ArgumentException("Invalid Base32 character in recovery key.");
            }
            sb.Append(upper);
        }

        var clean = sb.ToString();
        if (clean.Length != 52)
        {
            throw new ArgumentException($"Expected 52 Base32 characters for 32-byte key, got {clean.Length}.");
        }

        var output = new byte[KeyLengthBytes];
        var buffer = 0;
        var bitsLeft = 0;
        var outIndex = 0;

        for (var i = 0; i < clean.Length; i++)
        {
            var val = Base32Alphabet.IndexOf(clean[i]);
            buffer = (buffer << 5) | val;
            bitsLeft += 5;
            if (bitsLeft >= 8)
            {
                output[outIndex++] = (byte)((buffer >> (bitsLeft - 8)) & 0xFF);
                bitsLeft -= 8;
            }
        }

        var trailingMask = (1 << bitsLeft) - 1;
        if (bitsLeft > 0 && (buffer & trailingMask) != 0)
        {
            CryptographicOperations.ZeroMemory(output);
            throw new ArgumentException("Non-canonical trailing bits in Base32 recovery key.");
        }

        return output;
    }
}
