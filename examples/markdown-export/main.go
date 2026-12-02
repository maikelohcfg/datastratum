// The example is built separately with the Go standard library. Its process
// receives one typed result page on stdin and returns UTF-8 Markdown on stdout.
package main

import (
	"bufio"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"os"
	"strings"
)

type message struct {
	JSONRPC string          `json:"jsonrpc"`
	ID      int             `json:"id"`
	Method  string          `json:"method"`
	Params  json.RawMessage `json:"params"`
}
type cell struct {
	Kind  string          `json:"kind"`
	Value json.RawMessage `json:"value"`
}
type column struct {
	Name string `json:"name"`
	Type string `json:"nativeType"`
}
type page struct {
	Columns []column `json:"columns"`
	Rows    [][]cell `json:"rows"`
}

func escaped(s string) string {
	// Escape Markdown/HTML presentation while preserving newlines in a table cell.
	e := strings.NewReplacer("\\", "\\\\", "|", "\\|", "&", "&amp;", "<", "&lt;", ">", "&gt;", "\r\n", "<br>", "\r", "<br>", "\n", "<br>", "`", "\\`", "*", "\\*", "_", "\\_", "[", "\\[", "]", "\\]")
	return e.Replace(s)
}
func display(c cell) (string, error) {
	switch c.Kind {
	case "null":
		return "*NULL*", nil
	case "bool":
		var b bool
		if err := json.Unmarshal(c.Value, &b); err != nil {
			return "", err
		}
		return fmt.Sprint(b), nil
	case "bytes", "native_binary":
		var data []byte
		if err := json.Unmarshal(c.Value, &data); err != nil {
			return "", err
		}
		return "0x" + hex.EncodeToString(data), nil
	case "int64", "uint64", "decimal", "float", "text", "temporal", "uuid", "json", "native_text":
		var s string
		if err := json.Unmarshal(c.Value, &s); err != nil {
			return "", err
		}
		return escaped(s), nil
	}
	return "", fmt.Errorf("unknown cell type")
}
func format(p page, emit func(any) error) (string, error) {
	var out strings.Builder
	tableRow := func(parts []string) {
		out.WriteString("| ")
		out.WriteString(strings.Join(parts, " | "))
		out.WriteString(" |\n")
	}
	cols := make([]string, len(p.Columns))
	for i, c := range p.Columns {
		cols[i] = escaped(c.Name)
	}
	tableRow(cols)
	for i := range cols {
		cols[i] = "---"
	}
	tableRow(cols)
	stride := len(p.Rows)/64 + 1
	for i, row := range p.Rows {
		if len(row) != len(cols) {
			return "", fmt.Errorf("row width")
		}
		for j, c := range row {
			v, err := display(c)
			if err != nil {
				return "", err
			}
			cols[j] = v
		}
		tableRow(cols)
		if out.Len() > 4*1024*1024 {
			return "", fmt.Errorf("size")
		}
		if (i+1)%stride == 0 {
			if err := emit(map[string]any{"jsonrpc": "2.0", "method": "progress", "params": map[string]int{"rows": i + 1}}); err != nil {
				return "", err
			}
		}
	}
	return out.String(), nil
}
func main() {
	scanner := bufio.NewScanner(os.Stdin)
	scanner.Buffer(make([]byte, 4096), 2*1024*1024+4096)
	enc := json.NewEncoder(os.Stdout)
	enc.SetEscapeHTML(false)
	read := func(method string, id int) (message, bool) {
		var m message
		ok := scanner.Scan() && json.Unmarshal(scanner.Bytes(), &m) == nil && m.JSONRPC == "2.0" && m.Method == method && m.ID == id
		return m, ok
	}
	hello, ok := read("initialize", 1)
	var v struct {
		Min int `json:"minVersion"`
		Max int `json:"maxVersion"`
	}
	if !ok || json.Unmarshal(hello.Params, &v) != nil || v.Min > 1 || v.Max < 1 {
		os.Exit(2)
	}
	if enc.Encode(map[string]any{"jsonrpc": "2.0", "id": 1, "result": map[string]any{"protocol": 1, "capabilities": []string{"format-result-page"}}}) != nil {
		os.Exit(2)
	}
	req, ok := read("format", 2)
	var data page
	if !ok || json.Unmarshal(req.Params, &data) != nil {
		os.Exit(2)
	}
	output, err := format(data, enc.Encode)
	if err != nil {
		_ = enc.Encode(map[string]any{"jsonrpc": "2.0", "id": 2, "error": map[string]any{"code": -32001, "message": "The page could not be formatted"}})
		return
	}
	if enc.Encode(map[string]any{"jsonrpc": "2.0", "id": 2, "result": map[string]any{"rows": len(data.Rows), "text": output}}) != nil {
		os.Exit(2)
	}
}
