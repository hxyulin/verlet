// The names of the serial ports that the user has allowed for this site. A page
// and its worker cannot share a port, so both find it by name. The browser gives
// the USB IDs only. Boards with the same IDs count up in the browser's order.
export async function ports() {
  const named = new Map();
  for (const port of await navigator.serial.getPorts()) {
    const { usbVendorId, usbProductId } = port.getInfo();
    const id = n => n.toString(16).padStart(4, "0");
    const base = usbVendorId === undefined ? "Port" : `USB ${id(usbVendorId)}:${id(usbProductId)}`;
    let name = base;
    for (let n = 2; named.has(name); n++) name = `${base} #${n}`;
    named.set(name, port);
  }
  return named;
}
