// The serial ports that the user has allowed for this site, by name. A page and
// its worker cannot share a port, so both find it by name. The browser gives the
// USB IDs only, so boards with the same IDs share one name and none is chosen.
export async function ports() {
  const named = new Map();
  for (const port of await navigator.serial.getPorts()) {
    const { usbVendorId, usbProductId } = port.getInfo();
    const id = n => n.toString(16).padStart(4, "0");
    const name = usbVendorId === undefined ? "Port" : `USB ${id(usbVendorId)}:${id(usbProductId)}`;
    named.set(name, [...(named.get(name) ?? []), port]);
  }
  return named;
}

// The one port with this name, or none. Guessing could open another board.
export function only(named, name) {
  const [port, ...others] = named.get(name) ?? [];
  if (others.length) throw Error(`The browser cannot tell the ports named ${name} apart. Disconnect the others, or take back their permission.`);
  return port;
}
