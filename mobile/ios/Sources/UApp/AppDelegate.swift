import UIKit
import CUApp

@main
class AppDelegate: UIResponder, UIApplicationDelegate {
    var window: UIWindow?
    private let statusLabel = UILabel()

    func application(
        _ application: UIApplication,
        didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
    ) -> Bool {
        let viewController = UIViewController()
        viewController.view.backgroundColor = .systemBackground

        statusLabel.translatesAutoresizingMaskIntoConstraints = false
        statusLabel.textAlignment = .center
        statusLabel.numberOfLines = 0
        statusLabel.font = UIFont.preferredFont(forTextStyle: .body)
        statusLabel.text = "Running U-Lang program…"

        viewController.view.addSubview(statusLabel)
        NSLayoutConstraint.activate([
            statusLabel.centerXAnchor.constraint(equalTo: viewController.view.centerXAnchor),
            statusLabel.centerYAnchor.constraint(equalTo: viewController.view.centerYAnchor),
            statusLabel.leadingAnchor.constraint(greaterThanOrEqualTo: viewController.view.leadingAnchor, constant: 24),
            statusLabel.trailingAnchor.constraint(lessThanOrEqualTo: viewController.view.trailingAnchor, constant: -24)
        ])

        let appWindow = UIWindow(frame: UIScreen.main.bounds)
        appWindow.rootViewController = viewController
        appWindow.makeKeyAndVisible()
        self.window = appWindow

        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            let exitCode = u_ios_start()
            DispatchQueue.main.async {
                self?.statusLabel.text = "U-Lang exited with status \(exitCode)"
            }
        }

        return true
    }
}
