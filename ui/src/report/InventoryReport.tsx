import type { DeviceList } from '../ipc/bindings';
import { KIND_LABEL } from '../screens/devicesFormat';
import { reportDate, reportDay } from './format';
import styles from './Report.module.css';

type Props = {
  list: DeviceList;
  generatedMs: number;
  /** The network's name; the device list does not carry one. */
  label?: string;
  tzOffsetMin?: number;
};

/** Every device seen on the network on an A4 page, always in Paper. Hidden devices are left out. */
export function InventoryReport({ list, generatedMs, label = 'your network', tzOffsetMin = -new Date().getTimezoneOffset() }: Props) {
  const devices = list.devices.filter((d) => !d.hidden);
  return (
    <article className={styles.paper} data-theme="paper" data-preview="paper">
      <div className={styles.top}>
        <div>
          <div className={styles.eyebrow}>NetScope report</div>
          <h1 className={styles.title}>Network inventory: {label}</h1>
        </div>
        <div className={styles.meta}>
          <p>Generated {reportDate(generatedMs, tzOffsetMin)}</p>
          <p>{devices.length === 1 ? '1 device' : `${devices.length} devices`}</p>
        </div>
      </div>

      <table className={styles.table}>
        <thead>
          <tr>
            {['Name', 'IP', 'MAC', 'Brand', 'Kind', 'First seen', 'Open ports'].map((h) => (
              <th key={h} scope="col">
                {h}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {devices.map((d) => (
            <tr key={d.mac}>
              <th scope="row">{d.display_name}</th>
              <td className={styles.mono}>{d.ip}</td>
              <td className={styles.mono}>{d.mac}</td>
              <td>{d.vendor ?? (d.private_mac ? 'Private MAC' : '\u2013')}</td>
              <td>{KIND_LABEL[d.kind]}</td>
              <td className={styles.mono}>{reportDay(d.first_seen_ms, tzOffsetMin)}</td>
              <td className={styles.ports}>{d.ports.length ? d.ports.map((p) => `${p.port} ${p.label}`).join(', ') : 'None'}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <p className={styles.small}>Includes open ports per device.</p>
      <div className={styles.footer}>Measured by NetScope on this PC. Nothing was uploaded.</div>
    </article>
  );
}

