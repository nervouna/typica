package io.damao.typica.data

import java.util.Locale

sealed interface JsonValue {
    data class Object(val entries: Map<String, JsonValue>) : JsonValue
    data class Array(val elements: List<JsonValue>) : JsonValue
    data class Str(val value: String) : JsonValue
    data class Num(val raw: String) : JsonValue
    data class Bool(val value: Boolean) : JsonValue
    data object Null : JsonValue
}

object TypicaJsonCodec {

    fun parse(input: String): JsonValue {
        val parser = Parser(input)
        val value = parser.readValue()
        parser.skipWhitespace()
        if (!parser.isAtEnd()) {
            throw IllegalArgumentException("Unexpected trailing JSON content at index ${parser.index}")
        }
        return value
    }

    fun parseObjectOrNull(input: String): Map<String, JsonValue>? {
        val trimmed = input.trim()
        if (!trimmed.startsWith("{")) {
            return null
        }
        return runCatching {
            (parse(trimmed) as? JsonValue.Object)?.entries
        }.getOrNull()
    }

    fun encode(value: JsonValue, pretty: Boolean = false, indentLevel: Int = 0): String {
        val sb = StringBuilder()
        writeValue(sb, value, pretty, indentLevel)
        return sb.toString()
    }

    fun encodeObject(entries: Map<String, Any?>, pretty: Boolean = true): String {
        val mapped = linkedMapOf<String, JsonValue>()
        for (key in entries.keys.sorted()) {
            val raw = entries[key] ?: continue
            mapped[key] = toJsonValue(raw)
        }
        return encode(JsonValue.Object(mapped), pretty = pretty)
    }

    fun toJsonValue(raw: Any?): JsonValue {
        return when (raw) {
            null -> JsonValue.Null
            is JsonValue -> raw
            is String -> JsonValue.Str(raw)
            is Boolean -> JsonValue.Bool(raw)
            is Number -> JsonValue.Num(raw.toString())
            is Map<*, *> -> {
                val out = linkedMapOf<String, JsonValue>()
                for ((k, v) in raw) {
                    if (k is String) {
                        out[k] = toJsonValue(v)
                    }
                }
                JsonValue.Object(out)
            }
            is Iterable<*> -> JsonValue.Array(raw.map { toJsonValue(it) })
            else -> JsonValue.Str(raw.toString())
        }
    }

    fun asString(value: JsonValue?): String? = (value as? JsonValue.Str)?.value

    fun asDouble(value: JsonValue?): Double? = (value as? JsonValue.Num)?.raw?.toDoubleOrNull()

    fun asLong(value: JsonValue?): Long? {
        val raw = (value as? JsonValue.Num)?.raw ?: return null
        return raw.toLongOrNull() ?: raw.toDoubleOrNull()?.toLong()
    }

    fun asBoolean(value: JsonValue?): Boolean? = (value as? JsonValue.Bool)?.value

    private fun writeValue(sb: StringBuilder, value: JsonValue, pretty: Boolean, indent: Int) {
        when (value) {
            is JsonValue.Null -> sb.append("null")
            is JsonValue.Bool -> sb.append(if (value.value) "true" else "false")
            is JsonValue.Num -> sb.append(value.raw)
            is JsonValue.Str -> writeString(sb, value.value)
            is JsonValue.Array -> {
                if (value.elements.isEmpty()) {
                    sb.append("[]")
                    return
                }
                sb.append('[')
                value.elements.forEachIndexed { idx, elem ->
                    if (idx > 0) sb.append(',')
                    if (pretty) {
                        sb.append('\n')
                        repeat(indent + 2) { sb.append(' ') }
                    }
                    writeValue(sb, elem, pretty, indent + 2)
                }
                if (pretty) {
                    sb.append('\n')
                    repeat(indent) { sb.append(' ') }
                }
                sb.append(']')
            }
            is JsonValue.Object -> {
                if (value.entries.isEmpty()) {
                    sb.append("{}")
                    return
                }
                sb.append('{')
                val entries = value.entries.entries.toList()
                entries.forEachIndexed { idx, (k, v) ->
                    if (idx > 0) sb.append(',')
                    if (pretty) {
                        sb.append('\n')
                        repeat(indent + 2) { sb.append(' ') }
                    }
                    writeString(sb, k)
                    sb.append(if (pretty) ": " else ":")
                    writeValue(sb, v, pretty, indent + 2)
                }
                if (pretty) {
                    sb.append('\n')
                    repeat(indent) { sb.append(' ') }
                }
                sb.append('}')
            }
        }
    }

    private fun writeString(sb: StringBuilder, text: String) {
        sb.append('"')
        for (ch in text) {
            when (ch) {
                '"' -> sb.append("\\\"")
                '\\' -> sb.append("\\\\")
                '\b' -> sb.append("\\b")
                '\u000C' -> sb.append("\\f")
                '\n' -> sb.append("\\n")
                '\r' -> sb.append("\\r")
                '\t' -> sb.append("\\t")
                else -> {
                    if (ch.code < 0x20) {
                        sb.append(String.format(Locale.US, "\\u%04x", ch.code))
                    } else {
                        sb.append(ch)
                    }
                }
            }
        }
        sb.append('"')
    }

    private class Parser(private val input: String) {
        var index: Int = 0

        fun isAtEnd(): Boolean = index >= input.length

        fun skipWhitespace() {
            while (index < input.length && input[index].isWhitespace()) {
                index += 1
            }
        }

        fun readValue(): JsonValue {
            skipWhitespace()
            if (isAtEnd()) {
                throw IllegalArgumentException("Unexpected end of JSON input")
            }
            return when (val ch = input[index]) {
                '{' -> readObject()
                '[' -> readArray()
                '"' -> JsonValue.Str(readString())
                't', 'f' -> readBoolean()
                'n' -> readNull()
                '-', in '0'..'9' -> readNumber()
                else -> throw IllegalArgumentException("Unexpected JSON token '$ch' at $index")
            }
        }

        private fun readObject(): JsonValue.Object {
            index += 1
            skipWhitespace()
            val map = linkedMapOf<String, JsonValue>()
            if (!isAtEnd() && input[index] == '}') {
                index += 1
                return JsonValue.Object(map)
            }
            while (true) {
                skipWhitespace()
                if (isAtEnd() || input[index] != '"') {
                    throw IllegalArgumentException("Expected string key at $index")
                }
                val key = readString()
                skipWhitespace()
                if (isAtEnd() || input[index] != ':') {
                    throw IllegalArgumentException("Expected ':' at $index")
                }
                index += 1
                map[key] = readValue()
                skipWhitespace()
                if (isAtEnd()) {
                    throw IllegalArgumentException("Unterminated JSON object")
                }
                when (input[index]) {
                    ',' -> index += 1
                    '}' -> {
                        index += 1
                        return JsonValue.Object(map)
                    }
                    else -> throw IllegalArgumentException("Expected ',' or '}' at $index")
                }
            }
        }

        private fun readArray(): JsonValue.Array {
            index += 1
            skipWhitespace()
            val list = mutableListOf<JsonValue>()
            if (!isAtEnd() && input[index] == ']') {
                index += 1
                return JsonValue.Array(list)
            }
            while (true) {
                list.add(readValue())
                skipWhitespace()
                if (isAtEnd()) {
                    throw IllegalArgumentException("Unterminated JSON array")
                }
                when (input[index]) {
                    ',' -> index += 1
                    ']' -> {
                        index += 1
                        return JsonValue.Array(list)
                    }
                    else -> throw IllegalArgumentException("Expected ',' or ']' at $index")
                }
            }
        }

        private fun readString(): String {
            index += 1
            val sb = StringBuilder()
            while (index < input.length) {
                val ch = input[index]
                index += 1
                when (ch) {
                    '"' -> return sb.toString()
                    '\\' -> {
                        if (index >= input.length) {
                            throw IllegalArgumentException("Unterminated string escape")
                        }
                        val esc = input[index]
                        index += 1
                        when (esc) {
                            '"' -> sb.append('"')
                            '\\' -> sb.append('\\')
                            '/' -> sb.append('/')
                            'b' -> sb.append('\b')
                            'f' -> sb.append('\u000C')
                            'n' -> sb.append('\n')
                            'r' -> sb.append('\r')
                            't' -> sb.append('\t')
                            'u' -> {
                                if (index + 4 > input.length) {
                                    throw IllegalArgumentException("Invalid unicode escape")
                                }
                                val hex = input.substring(index, index + 4)
                                val code = hex.toIntOrNull(16)
                                    ?: throw IllegalArgumentException("Invalid hex escape $hex")
                                sb.append(code.toChar())
                                index += 4
                            }
                            else -> throw IllegalArgumentException("Invalid escape \\$esc")
                        }
                    }
                    else -> sb.append(ch)
                }
            }
            throw IllegalArgumentException("Unterminated JSON string")
        }

        private fun readBoolean(): JsonValue.Bool {
            return if (input.startsWith("true", index)) {
                index += 4
                JsonValue.Bool(true)
            } else if (input.startsWith("false", index)) {
                index += 5
                JsonValue.Bool(false)
            } else {
                throw IllegalArgumentException("Invalid boolean at $index")
            }
        }

        private fun readNull(): JsonValue.Null {
            if (input.startsWith("null", index)) {
                index += 4
                return JsonValue.Null
            }
            throw IllegalArgumentException("Invalid null literal at $index")
        }

        private fun readNumber(): JsonValue.Num {
            val start = index
            if (input[index] == '-') {
                index += 1
            }
            val digitsStart = index
            while (index < input.length && input[index].isDigit()) {
                index += 1
            }
            if (index == digitsStart) {
                throw IllegalArgumentException("Invalid number at $start")
            }
            if (index < input.length && input[index] == '.') {
                index += 1
                val fracStart = index
                while (index < input.length && input[index].isDigit()) {
                    index += 1
                }
                if (index == fracStart) {
                    throw IllegalArgumentException("Invalid fraction in number at $start")
                }
            }
            if (index < input.length && (input[index] == 'e' || input[index] == 'E')) {
                index += 1
                if (index < input.length && (input[index] == '+' || input[index] == '-')) {
                    index += 1
                }
                val expStart = index
                while (index < input.length && input[index].isDigit()) {
                    index += 1
                }
                if (index == expStart) {
                    throw IllegalArgumentException("Invalid exponent in number at $start")
                }
            }
            return JsonValue.Num(input.substring(start, index))
        }
    }
}
