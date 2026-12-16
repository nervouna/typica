using System.Globalization;

namespace Typica.Core.Theme;

public readonly record struct ParsedRgbaColor(byte R, byte G, byte B, byte A)
{
    public string ToHexString(bool includeAlpha = false) =>
        includeAlpha || A != 255
            ? $"#{R:X2}{G:X2}{B:X2}{A:X2}"
            : $"#{R:X2}{G:X2}{B:X2}";
}

public static class HexColorParser
{
    public static bool TryParse(string? hex, out ParsedRgbaColor color)
    {
        color = default;
        if (!ThemeSchemaCatalog.IsValidHexColor(hex))
        {
            return false;
        }

        var span = hex!.Trim().AsSpan(1);
        switch (span.Length)
        {
            case 3:
                if (!byte.TryParse(span.Slice(0, 1), NumberStyles.HexNumber, CultureInfo.InvariantCulture, out var r3)
                    || !byte.TryParse(span.Slice(1, 1), NumberStyles.HexNumber, CultureInfo.InvariantCulture, out var g3)
                    || !byte.TryParse(span.Slice(2, 1), NumberStyles.HexNumber, CultureInfo.InvariantCulture, out var b3))
                {
                    return false;
                }
                color = new ParsedRgbaColor((byte)(r3 * 17), (byte)(g3 * 17), (byte)(b3 * 17), 255);
                return true;

            case 6:
                if (!byte.TryParse(span.Slice(0, 2), NumberStyles.HexNumber, CultureInfo.InvariantCulture, out var r6)
                    || !byte.TryParse(span.Slice(2, 2), NumberStyles.HexNumber, CultureInfo.InvariantCulture, out var g6)
                    || !byte.TryParse(span.Slice(4, 2), NumberStyles.HexNumber, CultureInfo.InvariantCulture, out var b6))
                {
                    return false;
                }
                color = new ParsedRgbaColor(r6, g6, b6, 255);
                return true;

            case 8:
                if (!byte.TryParse(span.Slice(0, 2), NumberStyles.HexNumber, CultureInfo.InvariantCulture, out var r8)
                    || !byte.TryParse(span.Slice(2, 2), NumberStyles.HexNumber, CultureInfo.InvariantCulture, out var g8)
                    || !byte.TryParse(span.Slice(4, 2), NumberStyles.HexNumber, CultureInfo.InvariantCulture, out var b8)
                    || !byte.TryParse(span.Slice(6, 2), NumberStyles.HexNumber, CultureInfo.InvariantCulture, out var a8))
                {
                    return false;
                }
                color = new ParsedRgbaColor(r8, g8, b8, a8);
                return true;

            default:
                return false;
        }
    }

    public static ParsedRgbaColor ParseOrThrow(string hex)
    {
        if (!TryParse(hex, out var color))
        {
            throw new FormatException($"Invalid hex color token: '{hex}'.");
        }
        return color;
    }

    public static ParsedRgbaColor ParseOrDefault(string? hex, ParsedRgbaColor fallback) =>
        TryParse(hex, out var color) ? color : fallback;
}
