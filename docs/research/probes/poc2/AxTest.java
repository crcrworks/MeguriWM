// PoC 2: minimal Swing window used as the "Java" app type for AX write latency.
import javax.swing.*;
public class AxTest {
    public static void main(String[] a) {
        SwingUtilities.invokeLater(() -> {
            JFrame f = new JFrame("Meguri PoC2 Java");
            f.setSize(900, 650);
            f.setLocation(200, 200);
            f.add(new JLabel("Meguri PoC2 Java / Swing", SwingConstants.CENTER));
            f.setDefaultCloseOperation(JFrame.EXIT_ON_CLOSE);
            f.setVisible(true);
        });
    }
}
