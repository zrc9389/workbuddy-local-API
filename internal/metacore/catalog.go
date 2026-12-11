package metacore

import (
	"bytes"
	"encoding/base64"
	"errors"
	"net/url"
	"strconv"
	"strings"
)

// catalogNode is the durable subscription inventory. It intentionally stores
// only routing metadata: proxy secrets remain in the original provider file and
// are copied into the runtime provider subset only while the node is needed.
type catalogNode struct {
	ID       string `json:"id"`
	Name     string `json:"name"`
	Type     string `json:"type"`
	Provider string `json:"provider"`
}

type builtProviderCatalog struct {
	Nodes []catalogNode
	Raw   map[string][]byte
	YAML  bool
}

type providerCatalogBuilder interface {
	BuildProviderCatalog(providerID string, raw []byte) (builtProviderCatalog, error)
}

var errNoYAMLProxies = errors.New("provider has no yaml proxies block")

func (m *Manager) buildProviderCatalog(providerID string, raw []byte) (builtProviderCatalog, error) {
	if b, ok := m.core.(providerCatalogBuilder); ok {
		return b.BuildProviderCatalog(providerID, raw)
	}
	return parseProviderCatalog(providerID, raw)
}

func parseProviderCatalog(providerID string, raw []byte) (builtProviderCatalog, error) {
	if !safeID(providerID) || len(raw) == 0 {
		return builtProviderCatalog{}, ErrInvalid
	}
	payload := maybeBase64Provider(raw)
	entries, yamlFormat, err := parseYAMLProviderEntries(payload)
	if errors.Is(err, errNoYAMLProxies) {
		entries, err = parseURIProviderEntries(payload)
		yamlFormat = false
	}
	if err != nil || len(entries) == 0 {
		return builtProviderCatalog{}, errors.New("provider has no usable nodes")
	}
	result := builtProviderCatalog{YAML: yamlFormat, Raw: make(map[string][]byte, len(entries))}
	seen := make(map[string]struct{}, len(entries))
	for _, entry := range entries {
		if entry.name == "" || len(entry.name) > 512 || !allowedNodeType(entry.kind) {
			return builtProviderCatalog{}, errors.New("unsupported provider node")
		}
		if _, ok := seen[entry.name]; ok {
			return builtProviderCatalog{}, errors.New("duplicate provider node")
		}
		seen[entry.name] = struct{}{}
		name := providerID + "/" + entry.name
		id := shortHash(providerID + "\x00" + name)
		result.Nodes = append(result.Nodes, catalogNode{ID: id, Name: name, Type: entry.kind, Provider: providerID})
		result.Raw[id] = append([]byte(nil), entry.raw...)
	}
	return result, nil
}

func maybeBase64Provider(raw []byte) []byte {
	text := strings.TrimSpace(string(raw))
	if strings.Contains(text, "proxies:") || strings.Contains(text, "://") {
		return raw
	}
	compact := strings.Join(strings.Fields(text), "")
	if compact == "" {
		return raw
	}
	for _, enc := range []*base64.Encoding{base64.StdEncoding, base64.RawStdEncoding, base64.URLEncoding, base64.RawURLEncoding} {
		decoded, err := enc.DecodeString(compact)
		if err != nil || len(decoded) == 0 {
			continue
		}
		decodedText := string(decoded)
		if strings.Contains(decodedText, "proxies:") || strings.Contains(decodedText, "://") {
			return decoded
		}
	}
	return raw
}

type providerEntry struct {
	name string
	kind string
	raw  []byte
}

func parseYAMLProviderEntries(raw []byte) ([]providerEntry, bool, error) {
	lines := strings.Split(strings.ReplaceAll(string(raw), "\r\n", "\n"), "\n")
	start := -1
	var inline string
	for i, line := range lines {
		if leadingSpaces(line) != 0 {
			continue
		}
		key, value, ok := splitYAMLKeyValue(strings.TrimSpace(line))
		if ok && key == "proxies" {
			start = i
			inline = strings.TrimSpace(value)
			break
		}
	}
	if start < 0 {
		return nil, true, errNoYAMLProxies
	}
	if strings.HasPrefix(inline, "#") {
		inline = ""
	}
	if inline != "" {
		return parseInlineYAMLProxies(inline)
	}

	var entries []providerEntry
	var block []string
	itemIndent := -1
	flush := func() error {
		if len(block) == 0 {
			return nil
		}
		entry, err := providerEntryFromYAMLBlock(block, itemIndent)
		if err != nil {
			return err
		}
		entries = append(entries, entry)
		block = nil
		return nil
	}
	for i := start + 1; i < len(lines); i++ {
		line := lines[i]
		trimmed := strings.TrimSpace(line)
		if trimmed == "" || strings.HasPrefix(trimmed, "#") {
			continue
		}
		indent := leadingSpaces(line)
		if indent == 0 {
			break
		}
		if itemIndent < 0 {
			if !isYAMLListItem(trimmed) {
				return nil, true, errors.New("invalid provider proxies list")
			}
			itemIndent = indent
		}
		if indent == itemIndent && isYAMLListItem(trimmed) {
			if err := flush(); err != nil {
				return nil, true, err
			}
		}
		if indent < itemIndent {
			break
		}
		block = append(block, line)
	}
	if err := flush(); err != nil {
		return nil, true, err
	}
	if len(entries) == 0 {
		return nil, true, errors.New("provider has no usable nodes")
	}
	return entries, true, nil
}

func parseInlineYAMLProxies(value string) ([]providerEntry, bool, error) {
	value = strings.TrimSpace(value)
	if len(value) < 2 || value[0] != '[' || value[len(value)-1] != ']' {
		return nil, true, errors.New("invalid inline provider proxies")
	}
	parts := splitFlowEntries(value[1 : len(value)-1])
	entries := make([]providerEntry, 0, len(parts))
	for _, part := range parts {
		part = strings.TrimSpace(part)
		if part == "" {
			continue
		}
		name, kind := yamlFlowNameType(part)
		if name == "" || kind == "" {
			return nil, true, errors.New("invalid inline provider node")
		}
		entries = append(entries, providerEntry{name: name, kind: strings.ToLower(kind), raw: []byte("- " + part)})
	}
	if len(entries) == 0 {
		return nil, true, errors.New("provider has no usable nodes")
	}
	return entries, true, nil
}

func providerEntryFromYAMLBlock(block []string, itemIndent int) (providerEntry, error) {
	if len(block) == 0 || itemIndent < 0 {
		return providerEntry{}, errors.New("invalid provider node block")
	}
	first := strings.TrimSpace(block[0])
	var name, kind string
	if strings.HasPrefix(first, "-") {
		rest := strings.TrimSpace(strings.TrimPrefix(first, "-"))
		if strings.HasPrefix(rest, "{") {
			name, kind = yamlFlowNameType(rest)
		} else if key, value, ok := splitYAMLKeyValue(rest); ok {
			switch key {
			case "name":
				name = yamlScalar(value)
			case "type":
				kind = yamlScalar(value)
			}
		}
	}
	if name == "" || kind == "" {
		for _, line := range block[1:] {
			line = strings.TrimSpace(line)
			if line == "" || strings.HasPrefix(line, "#") {
				continue
			}
			key, value, ok := splitYAMLKeyValue(line)
			if !ok {
				continue
			}
			switch key {
			case "name":
				if name == "" {
					name = yamlScalar(value)
				}
			case "type":
				if kind == "" {
					kind = yamlScalar(value)
				}
			}
		}
	}
	if name == "" || kind == "" {
		return providerEntry{}, errors.New("provider node lacks name or type")
	}
	var normalized bytes.Buffer
	for i, line := range block {
		if len(line) >= itemIndent {
			line = line[itemIndent:]
		} else {
			line = strings.TrimLeft(line, " ")
		}
		if i > 0 {
			normalized.WriteByte('\n')
		}
		normalized.WriteString(line)
	}
	return providerEntry{name: name, kind: strings.ToLower(kind), raw: normalized.Bytes()}, nil
}

func parseURIProviderEntries(raw []byte) ([]providerEntry, error) {
	lines := strings.Split(strings.ReplaceAll(string(raw), "\r\n", "\n"), "\n")
	entries := make([]providerEntry, 0, len(lines))
	for _, line := range lines {
		line = strings.TrimSpace(line)
		if line == "" || strings.HasPrefix(line, "#") {
			continue
		}
		u, err := url.Parse(line)
		if err != nil || u.Scheme == "" {
			return nil, errors.New("invalid provider uri")
		}
		name := strings.TrimSpace(u.Fragment)
		if name == "" {
			return nil, errors.New("provider uri node lacks name")
		}
		kind := strings.ToLower(u.Scheme)
		switch kind {
		case "https":
			kind = "http"
		case "socks5h":
			kind = "socks5"
		case "hy2":
			kind = "hysteria2"
		}
		if !allowedNodeType(kind) {
			return nil, errors.New("unsupported provider uri node")
		}
		entries = append(entries, providerEntry{name: name, kind: kind, raw: []byte(line)})
	}
	if len(entries) == 0 {
		return nil, errors.New("provider has no usable nodes")
	}
	return entries, nil
}

func leadingSpaces(line string) int {
	count := 0
	for count < len(line) && line[count] == ' ' {
		count++
	}
	return count
}

func isYAMLListItem(trimmed string) bool {
	return trimmed == "-" || strings.HasPrefix(trimmed, "- ")
}

func splitYAMLKeyValue(s string) (string, string, bool) {
	inSingle, inDouble, escaped := false, false, false
	for i, r := range s {
		switch {
		case escaped:
			escaped = false
		case r == '\\' && inDouble:
			escaped = true
		case r == '\'' && !inDouble:
			inSingle = !inSingle
		case r == '"' && !inSingle:
			inDouble = !inDouble
		case r == ':' && !inSingle && !inDouble:
			key := strings.TrimSpace(s[:i])
			if key == "" || strings.ContainsAny(key, " {}[],") {
				return "", "", false
			}
			return key, s[i+1:], true
		}
	}
	return "", "", false
}

func yamlScalar(value string) string {
	value = strings.TrimSpace(value)
	if value == "" {
		return ""
	}
	if value[0] == '"' {
		for i := 1; i < len(value); i++ {
			if value[i] == '\\' {
				i++
				continue
			}
			if value[i] == '"' {
				if out, err := strconv.Unquote(value[:i+1]); err == nil {
					return out
				}
				return value[1:i]
			}
		}
		return strings.Trim(value, "\"")
	}
	if value[0] == '\'' {
		for i := 1; i < len(value); i++ {
			if value[i] != '\'' {
				continue
			}
			if i+1 < len(value) && value[i+1] == '\'' {
				i++
				continue
			}
			return strings.ReplaceAll(value[1:i], "''", "'")
		}
		return strings.Trim(value, "'")
	}
	if cut := strings.Index(value, " #"); cut >= 0 {
		value = value[:cut]
	}
	return strings.TrimSpace(value)
}

func yamlFlowNameType(value string) (string, string) {
	value = strings.TrimSpace(value)
	if strings.HasPrefix(value, "{") && strings.HasSuffix(value, "}") {
		value = value[1 : len(value)-1]
	}
	var name, kind string
	for _, part := range splitFlowEntries(value) {
		key, rawValue, ok := splitYAMLKeyValue(strings.TrimSpace(part))
		if !ok {
			continue
		}
		switch key {
		case "name":
			name = yamlScalar(rawValue)
		case "type":
			kind = yamlScalar(rawValue)
		}
	}
	return name, kind
}

func splitFlowEntries(value string) []string {
	var result []string
	start, depth := 0, 0
	inSingle, inDouble, escaped := false, false, false
	for i, r := range value {
		switch {
		case escaped:
			escaped = false
		case r == '\\' && inDouble:
			escaped = true
		case r == '\'' && !inDouble:
			inSingle = !inSingle
		case r == '"' && !inSingle:
			inDouble = !inDouble
		case (r == '{' || r == '[') && !inSingle && !inDouble:
			depth++
		case (r == '}' || r == ']') && !inSingle && !inDouble:
			if depth > 0 {
				depth--
			}
		case r == ',' && depth == 0 && !inSingle && !inDouble:
			result = append(result, value[start:i])
			start = i + 1
		}
	}
	result = append(result, value[start:])
	return result
}
