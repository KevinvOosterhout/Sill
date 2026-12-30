"""Map matched XPath elements (ElementTree syntax) to UTF-8 source offsets."""
import json
import sys
import xml.etree.ElementTree as ET
import xml.parsers.expat as expat

source = sys.stdin.buffer.read()
expression = sys.argv[1]
# Parse as UTF-8, like the workspace editor, regardless of the declaration.
root = ET.fromstring(source.decode("utf-8"))
wrapper = ET.Element("sill_document")
wrapper.append(root)
if expression.startswith("/"):
    matches = wrapper.findall("." + expression)
else:
    matches = root.findall(expression)
selected = set(matches)
offsets = []

parser = expat.ParserCreate("UTF-8")
def start(name, attrs):
    at = parser.CurrentByteIndex
    end = at
    quote = None
    while end < len(source):
        byte = source[end]
        if quote is not None:
            if byte == quote:
                quote = None
        elif byte in (34, 39):
            quote = byte
        elif byte == 62:
            end += 1
            break
        end += 1
    offsets.append((at, end))

parser.StartElementHandler = start
parser.Parse(source, True)
if len(offsets) != sum(1 for _ in root.iter()):
    raise ValueError("The XML source positions could not be matched.")
print(json.dumps([span for node, span in zip(root.iter(), offsets) if node in selected][:241]))
