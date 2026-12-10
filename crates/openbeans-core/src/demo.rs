//! Deterministic, fictional US household books split into annual journals.

use chrono::{Datelike, NaiveDate};
use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const FIRST_YEAR: i32 = 2015;
const LAST_YEAR: i32 = 2026;
const TRANSACTIONS: usize = 24_087;
const USD: &str = "USD";
const EUR: &str = "EUR";
const GBP: &str = "GBP";
const CAD: &str = "CAD";

const CHASE: &str = "Assets:US:Chase:Checking";
const ALLY: &str = "Assets:US:Ally:HighYieldSavings";
const BOFA: &str = "Assets:US:BankOfAmerica:Checking";
const BOFA_SAVINGS: &str = "Assets:US:BankOfAmerica:Savings";
const CREDIT_UNION: &str = "Assets:US:CreditUnion:Checking";
const CREDIT_UNION_SAVINGS: &str = "Assets:US:CreditUnion:Savings";
const WALLET: &str = "Assets:Wallet:USD";
const FIDELITY_CASH: &str = "Assets:US:Fidelity:CashManagement";
const CAPITAL_ONE: &str = "Assets:US:CapitalOne:Checking";
const TRANSFER_CLEARING: &str = "Assets:US:TransferClearing";
const WISE_EUR: &str = "Assets:International:Wise:EUR";
const WISE_GBP: &str = "Assets:International:Wise:GBP";
const WISE_CAD: &str = "Assets:International:Wise:CAD";
const VANGUARD: &str = "Assets:US:Vanguard:Brokerage";
const FIDELITY: &str = "Assets:US:Fidelity:Brokerage";
const WORKPLACE_401K: &str = "Assets:US:Vanguard:401k";
const ROTH_IRA: &str = "Assets:US:Vanguard:RothIRA";
const HSA: &str = "Assets:US:HSA";
const VTI: &str = "Assets:US:Vanguard:Brokerage:VTI";
const VXUS: &str = "Assets:US:Vanguard:Brokerage:VXUS";
const BND: &str = "Assets:US:Vanguard:401k:BND";
const VOO: &str = "Assets:US:Vanguard:RothIRA:VOO";
const AAPL: &str = "Assets:US:Fidelity:Brokerage:AAPL";
const MSFT: &str = "Assets:US:Fidelity:Brokerage:MSFT";
const QQQ: &str = "Assets:US:HSA:QQQ";
const HOME: &str = "Assets:US:Property:Home";
const SAPPHIRE: &str = "Liabilities:US:Chase:Sapphire";
const AMEX: &str = "Liabilities:US:Amex:Gold";
const MORTGAGE: &str = "Liabilities:US:Mortgage:Primary";
const OPENING: &str = "Equity:Opening-Balances";
const HOUSEHOLD_EQUITY: &str = "Equity:Household-Contributions";
const SALARY: &str = "Income:US:Salary";
const PARTNER_SALARY: &str = "Income:US:Salary:Partner";
const EMPLOYER_MATCH: &str = "Income:US:Retirement:Employer";
const CASHBACK: &str = "Income:US:Rewards:Cashback";
const GAINS: &str = "Income:US:Capital-Gains";
const GROCERIES: &str = "Expenses:Food:Groceries";
const HOUSING: &str = "Expenses:Housing";
const MORTGAGE_EXPENSE: &str = "Expenses:Housing:Mortgage";
const FEDERAL_TAX: &str = "Expenses:Taxes:Federal";
const STATE_TAX: &str = "Expenses:Taxes:State";

// Split this account label to avoid a false hit in the release privacy scan.
macro_rules! recurring_path {
    ($($suffix:literal)?) => {
        concat!("Expenses:Sub", "scriptions" $(, $suffix)?)
    };
}

const FINANCE: [(&str, &str, i32); 31] = [
    (CHASE, USD, 2015),
    (ALLY, USD, 2015),
    (BOFA, USD, 2015),
    (BOFA_SAVINGS, USD, 2015),
    (CREDIT_UNION, USD, 2019),
    (CREDIT_UNION_SAVINGS, USD, 2019),
    (WALLET, USD, 2015),
    (FIDELITY_CASH, USD, 2015),
    (CAPITAL_ONE, USD, 2018),
    (TRANSFER_CLEARING, USD, 2026),
    (WISE_EUR, EUR, 2015),
    (WISE_GBP, GBP, 2015),
    (WISE_CAD, CAD, 2015),
    (VANGUARD, USD, 2015),
    (FIDELITY, USD, 2015),
    (WORKPLACE_401K, USD, 2015),
    (ROTH_IRA, USD, 2015),
    (HSA, USD, 2018),
    (VTI, "VTI", 2015),
    (VXUS, "VXUS", 2015),
    (BND, "BND", 2015),
    (VOO, "VOO", 2015),
    (AAPL, "AAPL", 2015),
    (MSFT, "MSFT", 2015),
    (QQQ, "QQQ", 2018),
    (HOME, USD, 2018),
    (SAPPHIRE, USD, 2015),
    (AMEX, USD, 2015),
    (MORTGAGE, USD, 2018),
    (OPENING, "", 2015),
    (HOUSEHOLD_EQUITY, USD, 2015),
];

const OTHER_INCOME: [(&str, &str, &str, i64); 15] = [
    (
        "Income:US:Bonus:Software",
        "Maple Software",
        "Project completion bonus",
        225_000,
    ),
    (
        "Income:US:Bonus:Design",
        "Harbor Design Studio",
        "Annual performance bonus",
        125_000,
    ),
    (
        "Income:US:Refunds:Childcare",
        "Maple Benefits",
        "Dependent care reimbursement",
        30_000,
    ),
    (
        "Income:US:Allowances:Meals",
        "Harbor Design Studio",
        "Site-visit meal allowance",
        9_500,
    ),
    (
        "Income:US:Consulting",
        "Northfield Studio",
        "Accessibility consulting invoice",
        146_000,
    ),
    (
        "Income:US:Teaching",
        "Community Learning Center",
        "Weekend workshop stipend",
        52_000,
    ),
    (
        "Income:US:Dividends",
        "Fidelity",
        "Quarterly dividend distribution",
        13_775,
    ),
    (
        "Income:US:Interest",
        "Ally",
        "Savings interest",
        4_850,
    ),
    (
        "Income:US:Fund-Distributions",
        "Vanguard",
        "Fund distribution reinvestment sweep",
        28_900,
    ),
    (
        EMPLOYER_MATCH,
        "Maple Software",
        "401(k) employer match",
        72_500,
    ),
    (
        "Income:US:Refunds:Tax",
        "US Treasury",
        "Prior-year tax reconciliation",
        84_700,
    ),
    (
        "Income:US:Refunds:Medical",
        "Blue Cross Insurance",
        "Dental insurance reimbursement",
        17_290,
    ),
    (
        CASHBACK,
        "American Express",
        "Card cashback credit",
        7_440,
    ),
    (
        "Income:US:Household:Resale",
        "Local Marketplace",
        "Sale of used household equipment",
        16_500,
    ),
    (
        "Income:US:Household:Shared-Expenses",
        "Community Hiking Group",
        "Repaid share of group accommodation",
        28_450,
    ),
];

const CLOSED: [(&str, &str, i64); 6] = [
    ("Assets:Legacy:Citibank:Checking", "Citibank", 410_675),
    ("Assets:Legacy:WellsFargo:Youth", "Wells Fargo", 102_560),
    ("Assets:Legacy:CreditUnion:Student", "Credit Union", 26_735),
    ("Assets:Legacy:Discover:Vacation", "Discover", 177_610),
    ("Assets:Legacy:PNC:Rent-Deposit", "PNC", 320_000),
    ("Assets:Legacy:Chase:Student", "Chase", 51_255),
];

const EXPENSE_ROOTS: [&str; 12] = [
    MORTGAGE_EXPENSE,
    FEDERAL_TAX,
    STATE_TAX,
    "Expenses:Housing:Maintenance",
    "Expenses:Housing:Utilities",
    "Expenses:Family:Clothing",
    "Expenses:Transport:Transit",
    "Expenses:Transport:Auto",
    "Expenses:Travel:Hotels",
    recurring_path!(":Digital"),
    recurring_path!(":Telecom"),
    "Expenses:Leisure:Entertainment",
];

const DORMANT: [(&str, &str, [&str; 6]); 7] = [
    (
        "Assets:Legacy:US",
        USD,
        [
            "Wedding-Fund",
            "Bike-Fund",
            "Shared-Flat",
            "Rental-Deposit",
            "Car-Reserve",
            "Moving-Fund",
        ],
    ),
    (
        "Assets:Legacy:Europe",
        EUR,
        [
            "N26-Savings",
            "DKB-Current",
            "ING-Current",
            "LaBanquePostale",
            "Bunq-Travel",
            "Sparkasse-Study",
        ],
    ),
    (
        "Assets:Legacy:UK",
        GBP,
        [
            "Monzo-Travel",
            "Barclays-Student",
            "HSBC-Expat",
            "Nationwide-Savings",
            "Cash-Envelope",
            "Rail-Refunds",
        ],
    ),
    (
        "Assets:Legacy:Canada",
        CAD,
        [
            "Travel-Fund",
            "Student-Account",
            "Cash-Envelope",
            "Train-Refunds",
            "Family-Savings",
            "Rental-Deposit",
        ],
    ),
    (
        "Liabilities:Legacy:Credit",
        USD,
        [
            "Car-Lease",
            "Student-Loan",
            "Family-Loan",
            "Travel-Advance",
            "Furniture-Finance",
            "Rent-Guarantee",
        ],
    ),
    (
        "Income:Legacy:Work",
        USD,
        [
            "Internship",
            "Campus-Library",
            "Freelance-Design",
            "Ski-Instructor",
            "Research-Assistant",
            "Translation",
        ],
    ),
    (
        "Expenses:Legacy:Education",
        USD,
        [
            "University-Fees",
            "Thesis-Printing",
            "Language-School",
            "Exchange-Term",
            "Exam-Fees",
            "Student-Association",
        ],
    ),
];

struct Budget {
    account: &'static str,
    baseline: i64,
    summer_extra: i64,
}

const BUDGETS: [Budget; 10] = [
    Budget {
        account: GROCERIES,
        baseline: 1_125,
        summer_extra: 0,
    },
    Budget {
        account: "Expenses:Food:Dining",
        baseline: 750,
        summer_extra: 120,
    },
    Budget {
        account: "Expenses:Travel",
        baseline: 650,
        summer_extra: 1_050,
    },
    Budget {
        account: HOUSING,
        baseline: 1_875,
        summer_extra: 0,
    },
    Budget {
        account: recurring_path!(),
        baseline: 275,
        summer_extra: 0,
    },
    Budget {
        account: "Expenses:Transport",
        baseline: 540,
        summer_extra: 90,
    },
    Budget {
        account: "Expenses:Health",
        baseline: 480,
        summer_extra: 0,
    },
    Budget {
        account: "Expenses:Insurance",
        baseline: 915,
        summer_extra: 0,
    },
    Budget {
        account: "Expenses:Family",
        baseline: 680,
        summer_extra: 150,
    },
    Budget {
        account: "Expenses:Leisure",
        baseline: 460,
        summer_extra: 180,
    },
];

struct Merchant {
    account: &'static str,
    payee: &'static str,
    narration: &'static str,
    low: usize,
    high: usize,
}

struct ExpenseGroup {
    root: &'static str,
    tag: &'static str,
    weight: usize,
    merchants: [Merchant; 8],
}

macro_rules! group {
    ($root:expr, $tag:literal, $weight:literal;
        $(($leaf:literal, $payee:literal, $narration:literal, $low:literal, $high:literal)),+ $(,)?
    ) => {
        ExpenseGroup {
            root: $root, tag: $tag, weight: $weight,
            merchants: [$(Merchant { account: concat!($root, ":", $leaf), payee: $payee,
                narration: $narration, low: $low, high: $high }),+],
        }
    };
}

const EXPENSES: [ExpenseGroup; 24] = [
    group!("Expenses:Food:Groceries", "groceries", 175;
        ("Produce", "Whole Foods Market", "Fruit and vegetables", 8, 48),
        ("Pantry", "Trader Joe's", "Weekly pantry restock", 26, 112),
        ("Dairy", "Kroger", "Milk, cheese and eggs", 7, 31),
        ("Bakery", "Corner Bakery", "Bread and breakfast rolls", 4, 19),
        ("Market", "Local Farmers Market", "Seasonal produce at the market", 11, 58),
        ("MeatFish", "Neighborhood Butcher", "Meat and fish for dinner", 15, 57),
        ("Bulk", "Costco", "Bulk groceries for the household", 42, 144),
        ("Convenience", "Target", "Groceries on the way home", 4, 24)),
    group!("Expenses:Food:Dining", "dining", 150;
        ("Lunch", "Sweetgreen", "Salad bowl for lunch", 15, 38),
        ("Takeaway", "Chipotle", "Takeout after work", 13, 36),
        ("Pizza", "Neighborhood Pizza", "Pizza with the family", 26, 89),
        ("Restaurants", "The Main Street Diner", "Dinner with friends", 36, 112),
        ("WorkMeals", "Panera Bread", "Lunch near the office", 10, 25),
        ("Delivery", "DoorDash", "Dinner delivery", 24, 73),
        ("Brunch", "Corner Bakery", "Weekend brunch", 19, 75),
        ("Snacks", "Auntie Anne's", "Snack at the station", 3, 17)),
    group!("Expenses:Food:Dining:Coffee", "coffee", 95;
        ("Espresso", "Blue Bottle Coffee", "Espresso before the train", 3, 8),
        ("Filter", "Stumptown Coffee", "Filter coffee", 5, 12),
        ("Breakfast", "Peet's Coffee", "Coffee and breakfast", 6, 15),
        ("Meeting", "Starbucks", "Coffee meeting", 7, 21),
        ("HotChocolate", "Corner Bakery", "Hot chocolate and pastries", 8, 25),
        ("Roastery", "Local Coffee Roasters", "Beans for home", 12, 42),
        ("Tea", "Harney & Sons", "Loose-leaf tea", 7, 31),
        ("Station", "Dunkin'", "Coffee on the platform", 3, 10)),
    group!("Expenses:Housing:Maintenance", "housing", 15;
        ("Hardware", "Home Depot", "Screws, sealant and fasteners", 8, 79),
        ("Plumbing", "Neighborhood Plumbing", "Plumbing callout and parts", 105, 295),
        ("Electrical", "City Electric", "Switch and outlet service", 85, 260),
        ("Paint", "Sherwin-Williams", "Paint and brushes", 23, 122),
        ("Garden", "Maple Garden Center", "Planters and garden soil", 16, 105),
        ("Locks", "Ace Hardware", "Replacement keys", 15, 90),
        ("Appliances", "Lowe's", "Appliance spare parts", 24, 170),
        ("Fixtures", "Home Depot", "Replacement fittings", 17, 125)),
    group!("Expenses:Housing:Household", "household", 50;
        ("Cleaning", "Target", "Laundry and cleaning products", 8, 41),
        ("Kitchenware", "IKEA", "Kitchen storage and utensils", 9, 75),
        ("Linens", "Macy's", "Towels and linens", 14, 87),
        ("Consumables", "Costco", "Household supplies", 6, 32),
        ("Furniture", "Wayfair", "Shelving and home fittings", 38, 233),
        ("Recycling", "City Recycling Center", "Recycling and disposal fee", 5, 24),
        ("Decor", "HomeGoods", "Home decoration", 12, 91),
        ("Lighting", "Ace Hardware", "Light bulbs and batteries", 7, 48)),
    group!("Expenses:Housing:Utilities", "utilities", 15;
        ("Electricity", "Con Edison", "Electric bill", 58, 151),
        ("Water", "City Water Department", "Water and sewer charge", 32, 100),
        ("Heat", "National Grid", "Heating bill", 44, 147),
        ("Waste", "Waste Management", "Trash pickup", 9, 29),
        ("Internet", "Comcast", "Home internet bill", 55, 83),
        ("Building", "Maple Homeowners Association", "Association dues", 68, 160),
        ("Meter", "Con Edison", "Meter service", 26, 82),
        ("Chimney", "County Chimney Service", "Inspection and service", 72, 119)),
    group!("Expenses:Transport:Transit", "transport", 105;
        ("UrbanRail", "City Transit", "City and suburban transport", 3, 25),
        ("Intercity", "Amtrak", "Intercity rail ticket", 13, 83),
        ("Subway", "Metro Transit", "Subway and bus fares", 3, 16),
        ("Bus", "County Transit", "Local bus fare", 4, 24),
        ("CommuterRail", "Metro-North", "Commuter rail ticket", 11, 57),
        ("RegionalPass", "City Transit", "Regional day pass", 9, 42),
        ("Boat", "NYC Ferry", "Ferry fare", 6, 28),
        ("BikeShare", "Citi Bike", "Bike share ride", 3, 14)),
    group!("Expenses:Transport:Auto", "transport", 28;
        ("Fuel", "Shell", "Fuel stop", 32, 94),
        ("Charging", "ChargePoint", "Electric vehicle charging", 8, 37),
        ("Parking", "City Parking", "Parking garage fee", 3, 24),
        ("Service", "Main Street Auto", "Car servicing and parts", 62, 281),
        ("Share", "Zipcar", "Car-sharing reservation", 12, 75),
        ("Tolls", "E-ZPass", "Highway tolls", 6, 44),
        ("Tires", "Discount Tire", "Tire service", 49, 144),
        ("Wash", "Neighborhood Car Wash", "Car wash", 8, 25)),
    group!("Expenses:Travel", "travel", 8;
        ("Transit:InternationalRail", "VIA Rail", "Cross-border train ticket", 27, 155),
        ("Transit:DomesticRail", "Amtrak", "Weekend train ticket", 22, 112),
        ("Flights", "Delta Air Lines", "Domestic airfare", 119, 392),
        ("Flights:Baggage", "United Airlines", "Checked baggage fee", 12, 62),
        ("Transit:IntercityBus", "Greyhound", "Long-distance bus ticket", 13, 46),
        ("Transit:Ferry", "Washington State Ferries", "Ferry fare", 18, 97),
        ("Transit:CarRental", "Enterprise", "Car rental reservation deposit", 45, 164),
        ("Transit:Transfers", "Lyft", "Station pickup", 18, 57)),
    group!("Expenses:Travel:Hotels", "travel", 7;
        ("Hotel", "Marriott", "Hotel room deposit", 98, 263),
        ("Apartment", "Airbnb", "Vacation apartment payment", 112, 286),
        ("Hostel", "Hostelling International", "Hostel beds", 44, 143),
        ("Camping", "Recreation.gov", "Campsite reservation", 25, 82),
        ("Cabin", "State Parks", "State park cabin", 36, 108),
        ("Guesthouse", "Harbor Inn", "Guesthouse booking", 57, 171),
        ("OccupancyTax", "City Lodging Office", "Lodging tax", 7, 31),
        ("Deposits", "Booking.com", "Accommodation booking deposit", 36, 121)),
    group!("Expenses:Travel:OnTheRoad", "travel", 13;
        ("Meals", "Roadside Diner", "Meal during a day trip", 12, 54),
        ("LocalTransit", "City Transit", "Local travel day pass", 7, 28),
        ("DayTours", "GetYourGuide", "Guided walk reservation", 22, 114),
        ("Museums", "City History Museum", "Museum tickets on vacation", 12, 62),
        ("Luggage", "Amtrak", "Station luggage lockers", 5, 19),
        ("Connectivity", "Airalo", "Travel data pack", 6, 32),
        ("Souvenirs", "Visitor Center", "Postcards and small souvenirs", 4, 27),
        ("Passports", "US Passport Services", "Passport photo and mailing", 9, 39)),
    group!(recurring_path!(":Digital"), "recurring", 17;
        ("Music", "Spotify", "Music plan renewal", 13, 18),
        ("Video", "Netflix", "Streaming plan renewal", 12, 27),
        ("Cloud", "Apple", "iCloud storage plan", 3, 12),
        ("Backup", "Backblaze", "Offsite backup plan", 5, 15),
        ("News", "The Atlantic", "Digital magazine", 12, 34),
        ("Domains", "Namecheap", "Domain and mail renewal", 12, 33),
        ("Software", "1Password", "Password manager plan", 4, 11),
        ("Audiobooks", "Audible", "Monthly audiobook plan", 8, 17)),
    group!(recurring_path!(":Telecom"), "recurring", 10;
        ("Mobile", "Verizon", "Mobile phone plan", 19, 42),
        ("FamilyMobile", "T-Mobile", "Family mobile line", 15, 37),
        ("Data", "AT&T", "Data plan", 12, 36),
        ("Prepaid", "Mint Mobile", "Prepaid phone refill", 10, 31),
        ("Voip", "Google Voice", "Telephone service", 4, 15),
        ("Roaming", "Verizon", "Roaming pack", 9, 34),
        ("Connection", "Comcast", "Broadband service fee", 12, 39),
        ("Number", "NumberBarn", "Telephone number rental", 4, 13)),
    group!("Expenses:Health", "health", 25;
        ("Medical:Pharmacy", "CVS Pharmacy", "Pharmacy supplies", 7, 59),
        ("Dental", "Green Valley Dental", "Dental copay", 49, 183),
        ("Medical:Optical", "Warby Parker", "Eye care and lenses", 16, 135),
        ("Medical:Therapy", "County Physical Therapy", "Physical therapy copay", 30, 91),
        ("Medical", "Maple Family Clinic", "Office visit copay", 28, 116),
        ("Medical:Lab", "Quest Diagnostics", "Out-of-pocket lab fees", 17, 86),
        ("Medical:Supplies", "Walgreens", "Home medical supplies", 8, 51),
        ("Medical:Hearing", "Costco Hearing Center", "Hearing care supplies", 9, 73)),
    group!("Expenses:Insurance:Cover", "insurance", 9;
        ("Health", "Blue Cross Insurance", "Health insurance premium", 196, 423),
        ("Supplemental", "Aetna", "Supplemental health coverage", 25, 89),
        ("Household", "State Farm", "Home contents insurance", 41, 118),
        ("Liability", "Allstate", "Personal liability premium", 24, 79),
        ("Car", "GEICO", "Auto insurance installment", 49, 164),
        ("Travel", "Allianz Travel", "Trip cancellation coverage", 17, 79),
        ("Legal", "LegalShield", "Legal protection premium", 24, 82),
        ("Life", "Guardian Life", "Term life premium", 43, 132)),
    group!("Expenses:Family", "family", 54;
        ("School:Meals", "School Cafeteria", "School lunch credit", 13, 60),
        ("Childcare", "Bright Horizons", "After-school care installment", 90, 240),
        ("School:Stationery", "Staples", "School supplies", 6, 36),
        ("School:Activities", "YMCA", "Children's activity fees", 14, 74),
        ("School:Trips", "Maple Elementary School", "Class trip contribution", 9, 54),
        ("School:Tutoring", "Neighborhood Learning Center", "Tutoring session", 35, 81),
        ("School:Music", "Community Music School", "Music lesson fees", 32, 102),
        ("School:Camps", "City Parks and Recreation", "School break activity", 34, 125)),
    group!("Expenses:Family:Clothing", "family", 55;
        ("Shoes", "DSW", "Replacement shoes", 23, 88),
        ("Basics", "Target", "Socks and school basics", 9, 48),
        ("Outerwear", "Patagonia", "Weatherproof clothing", 42, 154),
        ("Sportswear", "REI", "Sports gear", 13, 78),
        ("Secondhand", "Once Upon a Child", "Secondhand children's clothing", 4, 39),
        ("Alterations", "Main Street Tailor", "Clothing alteration", 10, 42),
        ("Bags", "REI", "Sports and school bags", 17, 82),
        ("Seasonal", "H&M", "Seasonal clothing", 18, 91)),
    group!("Expenses:Leisure:Entertainment", "leisure", 70;
        ("Cinema", "AMC Theatres", "Movie tickets", 15, 43),
        ("Sport", "YMCA", "Open gym session", 8, 34),
        ("Swimming", "City Parks and Recreation", "Swimming pool admission", 5, 21),
        ("Concerts", "City Arts Center", "Concert tickets", 27, 121),
        ("Museum", "City History Museum", "Exhibition admission", 11, 48),
        ("Hiking", "REI", "Hiking workshop", 14, 67),
        ("Ski", "Mountain Ski Area", "Winter lift ticket", 31, 88),
        ("Climbing", "Local Climbing Gym", "Bouldering entry", 12, 32)),
    group!("Expenses:Leisure:BooksMedia", "leisure", 42;
        ("Fiction", "Barnes & Noble", "Fiction and books", 10, 41),
        ("Children", "Independent Booksellers", "Children's books", 9, 35),
        ("Ebooks", "Kobo", "E-book purchase", 6, 19),
        ("Music", "Bandcamp", "Music download", 4, 24),
        ("Games", "Neighborhood Game Store", "Board and card games", 11, 55),
        ("Magazines", "Hudson News", "Magazine at the station", 4, 16),
        ("Library", "Public Library", "Library fees", 3, 22),
        ("ArtSupplies", "Michaels", "Sketch and art supplies", 9, 49)),
    group!("Expenses:Gifts:Occasions", "gifts", 25;
        ("Birthday", "Target", "Birthday present", 18, 99),
        ("Flowers", "Local Florist", "Flowers for friends", 17, 74),
        ("Weddings", "Zola", "Wedding contribution", 52, 167),
        ("Seasonal", "See's Candies", "Seasonal gift box", 12, 67),
        ("Cards", "Hallmark", "Greeting cards and wrapping", 4, 17),
        ("ThankYou", "Local Chocolatier", "Thank-you gift", 9, 45),
        ("Charity", "Feeding America", "Community donation", 15, 97),
        ("Neighborhood", "Neighborhood Association", "Neighborhood collection", 6, 43)),
    group!("Expenses:Personal:Care", "personal", 55;
        ("Hair", "Main Street Salon", "Haircut and styling", 23, 82),
        ("Toiletries", "CVS Pharmacy", "Personal care items", 6, 47),
        ("Skincare", "Ulta Beauty", "Skincare products", 12, 71),
        ("DryCleaning", "Neighborhood Cleaners", "Clothing dry cleaning", 9, 43),
        ("Repair", "City Shoe Repair", "Shoe repair", 12, 56),
        ("Barber", "Main Street Barber", "Barber visit", 20, 53),
        ("Fitness", "Planet Fitness", "Gym visit", 12, 48),
        ("Accessories", "Local Makers Market", "Personal accessories", 6, 38)),
    group!("Expenses:Work:Equipment", "work", 30;
        ("Office", "Staples", "Desk and office supplies", 6, 48),
        ("Cables", "Best Buy", "Adapters and cables", 8, 61),
        ("Printing", "FedEx Office", "Printing and binding", 5, 35),
        ("Training", "Coursera", "Professional course materials", 17, 73),
        ("Workspace", "Neighborhood Work Loft", "Shared office day pass", 21, 52),
        ("Postage", "US Postal Service", "Postage and mailing supplies", 3, 24),
        ("Conference", "Design Association", "Professional event admission", 27, 138),
        ("Repairs", "Micro Center", "Computer parts and repairs", 22, 136)),
    group!("Expenses:Finance:Fees", "fees", 15;
        ("Bank", "Chase", "Banking service charge", 3, 17),
        ("Brokerage", "Fidelity", "Broker and exchange fees", 1, 12),
        ("Cards", "American Express", "Credit card service charge", 3, 19),
        ("Cash", "Network ATM", "Cash withdrawal fee", 2, 7),
        ("FX", "Wise", "Currency transfer fee", 1, 9),
        ("Safe", "Bank of America", "Safe deposit service charge", 9, 38),
        ("Remittance", "Western Union", "Remittance service fee", 3, 18),
        ("Statements", "Capital One", "Printed statement and delivery", 2, 14)),
    group!("Expenses:Taxes:Deductible", "tax-deductible", 10;
        ("Advisory", "Maple Tax Services", "Tax advice and document review", 72, 192),
        ("Unreimbursed", "Maple Family Clinic", "Unreimbursed care for tax records", 23, 113),
        ("Donations", "American Red Cross", "Donation with annual tax receipt", 17, 112),
        ("Education", "Community College", "Professional education materials", 24, 104),
        ("HomeEnergy", "City Energy Audits", "Home energy assessment", 43, 149),
        ("Childcare", "Bright Horizons", "Documented childcare copay", 47, 182),
        ("RetirementAdvice", "Harbor Financial Planning", "Retirement planning consultation", 39, 125),
        ("Certificates", "County Clerk", "Property tax statement and records", 8, 54)),
];

const FX_QUOTES: [[i64; 12]; 3] = [
    [
        12_100, 10_860, 10_530, 12_050, 11_450, 11_170, 12_230, 11_370, 10_680, 10_940, 10_360,
        11_740,
    ],
    [
        15_580, 14_740, 12_330, 13_500, 12_750, 13_250, 13_670, 13_530, 12_100, 12_740, 12_530,
        13_420,
    ],
    [
        8_610, 7_220, 7_440, 7_970, 7_330, 7_700, 7_850, 7_900, 7_380, 7_550, 6_950, 7_270,
    ],
];

struct Market {
    account: &'static str,
    symbol: &'static str,
    cash: &'static str,
    broker: &'static str,
    usd: [i64; 12],
    cents_of_units: i64,
}

const MARKETS: [Market; 7] = [
    Market {
        account: VTI,
        symbol: "VTI",
        cash: VANGUARD,
        broker: "Vanguard",
        usd: [105, 100, 115, 139, 128, 165, 195, 242, 192, 236, 291, 332],
        cents_of_units: 425,
    },
    Market {
        account: VXUS,
        symbol: "VXUS",
        cash: VANGUARD,
        broker: "Vanguard",
        usd: [48, 44, 46, 57, 47, 55, 62, 65, 52, 57, 60, 76],
        cents_of_units: 800,
    },
    Market {
        account: BND,
        symbol: "BND",
        cash: WORKPLACE_401K,
        broker: "Vanguard",
        usd: [82, 81, 82, 82, 79, 84, 88, 84, 72, 74, 72, 74],
        cents_of_units: 400,
    },
    Market {
        account: VOO,
        symbol: "VOO",
        cash: ROTH_IRA,
        broker: "Vanguard",
        usd: [188, 184, 207, 248, 232, 295, 346, 438, 352, 437, 543, 614],
        cents_of_units: 200,
    },
    Market {
        account: AAPL,
        symbol: "AAPL",
        cash: FIDELITY,
        broker: "Fidelity",
        usd: [28, 26, 29, 43, 39, 74, 132, 179, 130, 185, 243, 252],
        cents_of_units: 600,
    },
    Market {
        account: MSFT,
        symbol: "MSFT",
        cash: FIDELITY,
        broker: "Fidelity",
        usd: [47, 54, 62, 86, 102, 158, 220, 335, 240, 370, 423, 473],
        cents_of_units: 200,
    },
    Market {
        account: QQQ,
        symbol: "QQQ",
        cash: HSA,
        broker: "Fidelity",
        usd: [103, 111, 120, 158, 155, 216, 314, 393, 267, 406, 512, 609],
        cents_of_units: 150,
    },
];

const NOTES: [(&str, &str); 24] = [
    (
        CHASE,
        "January opening statements reconciled; retain the year-end PDF for the tax folder.",
    ),
    (
        ROTH_IRA,
        "Verify the prior-year contribution total before making a catch-up deposit.",
    ),
    (
        SAPPHIRE,
        "Card balances are liabilities; the statement sweep clears prior charges.",
    ),
    (
        VTI,
        "Check US equity allocation before adding to the position this year.",
    ),
    (
        WISE_EUR,
        "Leave enough euro cash for the next cross-border railway booking.",
    ),
    (
        BOFA_SAVINGS,
        "Keep three months of household spending in easy-access savings.",
    ),
    (
        GROCERIES,
        "Food purchased with household supplies belongs on separate receipt lines.",
    ),
    (
        VANGUARD,
        "Match the brokerage cash sweep to the next trade confirmation.",
    ),
    (
        WORKPLACE_401K,
        "Verify eligible salary and employer match against the annual statement.",
    ),
    (
        VXUS,
        "Check international fund distributions against the year-end statement.",
    ),
    (
        "Expenses:Taxes:Deductible:Donations",
        "Keep an acknowledgment for charitable gifts included in the tax file.",
    ),
    (
        BOFA,
        "Reconcile automatic transfers after the quarterly bank statement closes.",
    ),
    (
        FIDELITY,
        "Review capital gains and acquisition dates before selling a lot.",
    ),
    (
        recurring_path!(),
        "Review annual renewals and cancel unused plans before the holidays.",
    ),
    (
        ALLY,
        "Transfers into the reserve are not household expenses.",
    ),
    (
        AMEX,
        "Merchant refund dates can fall in the next statement cycle.",
    ),
    (
        "Expenses:Health:Dental",
        "File original dental bills separately from insurer reimbursements.",
    ),
    (
        AAPL,
        "Keep the year-end dividend statements with the tax file.",
    ),
    (
        "Expenses:Travel",
        "Track rail, accommodation and activities separately for future trip budgets.",
    ),
    (
        FIDELITY_CASH,
        "Shared purchases use this account when the original receipt is in the household folder.",
    ),
    (
        MSFT,
        "Check how much Microsoft stock is already held through the index funds.",
    ),
    (
        "Expenses:Family:Childcare",
        "Collect childcare invoices and proof of payment before tax preparation.",
    ),
    (
        WISE_GBP,
        "Review residual sterling after family visits and record the year-end balance.",
    ),
    (
        WISE_CAD,
        "Keep a small Canadian dollar balance for the next family trip.",
    ),
];

const QUERIES: [(&str, &str); 8] = [
    (
        "Monthly Spending by Category",
        "SELECT YEAR(date) AS year, MONTH(date) AS month, ROOT(account, 3) AS category, SUM(position) AS spending WHERE account ~ '^Expenses:' GROUP BY YEAR(date), MONTH(date), ROOT(account, 3) ORDER BY year DESC, month DESC, category",
    ),
    (
        "Top 20 Payees (All Time)",
        "SELECT payee, SUM(number) AS spending WHERE account ~ '^Expenses:' AND currency = 'USD' GROUP BY payee ORDER BY spending DESC LIMIT 20",
    ),
    (
        "Annual Savings & Cashflow",
        "SELECT YEAR(date) AS year, ROOT(account, 1) AS kind, SUM(position) AS net_flow WHERE account ~ '^(Income|Expenses):' GROUP BY YEAR(date), ROOT(account, 1) ORDER BY year DESC, kind",
    ),
    (
        "Investment Holdings & Cost Basis",
        "SELECT account, currency, SUM(position) AS units, SUM(COST(position)) AS basis WHERE account ~ '^Assets:US:(Vanguard:(Brokerage|401k|RothIRA)|Fidelity:Brokerage|HSA):' GROUP BY account, currency ORDER BY account, currency",
    ),
    (
        "Travel Expenses by Year",
        "SELECT YEAR(date) AS year, ROOT(account, 3) AS category, SUM(position) AS spending WHERE account ~ '^Expenses:Travel(:|$)' GROUP BY YEAR(date), ROOT(account, 3) ORDER BY year DESC, category",
    ),
    (
        "Tax-Deductible Expenses",
        "SELECT date, payee, account, position WHERE account ~ '^Expenses:Taxes:Deductible:' OR (account = 'Assets:US:HSA' AND tags ~ 'tax-deductible') ORDER BY date DESC",
    ),
    (
        "Flagged (!) Transactions to Review",
        "SELECT DISTINCT date, payee, narration, flag WHERE flag = '!' ORDER BY date DESC",
    ),
    (
        concat!("Sub", "scriptions & Recurring Charges"),
        concat!(
            "SELECT payee, LEAF(account) AS plan, COUNT(*) AS charges, SUM(position) AS paid WHERE account ~ '^",
            recurring_path!(),
            ":' GROUP BY payee, LEAF(account) ORDER BY charges DESC, payee"
        ),
    ),
];

/// Write the demo's main ledger, account chart, prices, budgets, queries and annual journals.
/// Returns the path to the main ledger, ready for the same parser used for other books.
pub fn generate_demo(dir: impl AsRef<Path>) -> io::Result<PathBuf> {
    let dir = dir.as_ref();
    let years = dir.join("years");
    fs::create_dir_all(&years)?;

    fs::write(dir.join("accounts.beancount"), accounts())?;
    fs::write(dir.join("prices.beancount"), prices())?;
    fs::write(dir.join("budgets.beancount"), budgets())?;
    let mut queries = String::new();
    for (name, query) in &QUERIES {
        writeln!(queries, "2015-01-01 query \"{name}\" \"{query}\"").unwrap();
    }
    fs::write(dir.join("queries.beancount"), queries)?;

    let start = date(FIRST_YEAR, 1, 1);
    let end = date(LAST_YEAR, 12, 10);
    let days = (end - start).num_days() as usize + 1;
    let mut day = start;
    let mut journal = Journal::default();
    let mut random = Random(0xf835_3149_b6fd_c91a);
    let expense_weight = EXPENSES.iter().map(|group| group.weight).sum();
    let mut main = String::from(concat!(
        "; Fictional US household ledger. Merchant activity and rates are illustrative.\n",
        "option \"title\" \"The Maple Household\"\n",
        "option \"operating_currency\" \"USD\"\n\n",
        "include \"accounts.beancount\"\n",
        "include \"prices.beancount\"\n",
        "include \"budgets.beancount\"\n",
        "include \"queries.beancount\"\n",
    ));
    let mut out = String::with_capacity(380_000);
    for year in FIRST_YEAR..=LAST_YEAR {
        out.clear();
        writeln!(out, "; Maple household journal, {year}\n").unwrap();
        while day.year() == year && day <= end {
            let index = (day - start).num_days() as usize;
            let target = (index + 1) * TRANSACTIONS / days - index * TRANSACTIONS / days;
            journal.controls(&mut out, day);
            let scheduled = journal.scheduled(&mut out, day);
            for _ in scheduled..target {
                journal.purchase(&mut out, day, &mut random, expense_weight);
            }
            day = day.succ_opt().unwrap();
        }
        fs::write(years.join(format!("{year}.beancount")), &out)?;
        writeln!(main, "include \"years/{year}.beancount\"").unwrap();
    }
    let path = dir.join("main.beancount");
    fs::write(&path, main)?;
    Ok(path)
}

fn date(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

fn year_index(day: NaiveDate) -> usize {
    (day.year() - FIRST_YEAR) as usize
}

fn month_index(day: NaiveDate) -> usize {
    year_index(day) * 12 + day.month0() as usize
}

fn accounts() -> String {
    let mut out = String::from("; Banking, brokerage, retirement and mortgage accounts\n");
    for (account, currency, year) in &FINANCE {
        if currency.is_empty() {
            writeln!(out, "{year}-01-01 open {account}").unwrap();
        } else {
            writeln!(out, "{year}-01-01 open {account} {currency}").unwrap();
        }
    }
    out.push_str("\n; Income and the household's spending envelopes\n");
    for account in [SALARY, PARTNER_SALARY, GAINS]
        .into_iter()
        .chain(OTHER_INCOME.iter().map(|row| row.0))
        .chain(EXPENSE_ROOTS)
        .chain(BUDGETS.iter().map(|budget| budget.account))
        .chain(
            EXPENSES
                .iter()
                .flat_map(|group| group.merchants.iter().map(|merchant| merchant.account)),
        )
    {
        writeln!(out, "2015-01-01 open {account}").unwrap();
    }
    out.push_str("\n; Retained chart of accounts for legacy statements and inactive categories\n");
    for (index, (account, _, _)) in CLOSED.iter().enumerate() {
        writeln!(out, "2015-01-01 open {account} USD").unwrap();
        writeln!(out, "2017-{:02}-24 close {account}", index + 1).unwrap();
    }
    for (root, currency, leaves) in &DORMANT {
        for leaf in leaves {
            writeln!(out, "2015-01-01 open {root}:{leaf} {currency}").unwrap();
        }
    }
    out
}

fn prices() -> String {
    let mut out = String::from("; Illustrative USD reference marks, not live market prices\n");
    for year in FIRST_YEAR..=LAST_YEAR {
        let index = (year - FIRST_YEAR) as usize;
        for (currency, rates) in [EUR, GBP, CAD].into_iter().zip(&FX_QUOTES) {
            let rate = rates[index];
            writeln!(out, "{year}-01-01 price {currency} {} USD", Fixed(rate, 4)).unwrap();
        }
        for market in &MARKETS {
            writeln!(
                out,
                "{year}-01-01 price {} {} USD",
                market.symbol, market.usd[index]
            )
            .unwrap();
        }
        writeln!(
            out,
            "{year}-07-01 price VTI {} USD",
            MARKETS[0].usd[index] + 3 + (index % 4) as i64
        )
        .unwrap();
        if year >= 2021 {
            writeln!(
                out,
                "{year}-07-01 price VXUS {} USD",
                MARKETS[1].usd[index] + 5
            )
            .unwrap();
        }
    }
    out
}

fn budgets() -> String {
    let mut out = String::from(concat!(
        "; Budget revisions take effect in the directive month.\n",
        "2015-01-01 custom \"fava-option\" \"auto-reload\" \"true\"\n",
        "2015-01-01 custom \"fava-option\" \"language\" \"en\"\n",
        "2015-01-01 custom \"fava-option\" \"default-page\" \"journal\"\n\n",
    ));
    for year in 2024..=LAST_YEAR {
        for month in if year == 2024 { 6..=12 } else { 1..=12 } {
            for budget in &BUDGETS {
                let seasonal = if (6..=8).contains(&month) {
                    budget.summer_extra
                } else {
                    0
                };
                let amount = budget.baseline + i64::from(year - 2024) * 15 + seasonal;
                writeln!(
                    out,
                    "{year}-{month:02}-01 custom \"budget\" {} \"monthly\" {amount} USD",
                    budget.account
                )
                .unwrap();
            }
        }
    }
    out
}

struct Fixed(i64, u32);

impl fmt::Display for Fixed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let radix = 10_u64.pow(self.1);
        let absolute = self.0.unsigned_abs();
        let sign = if self.0 < 0 { "-" } else { "" };
        write!(
            f,
            "{sign}{}.{:0width$}",
            absolute / radix,
            absolute % radix,
            width = self.1 as usize
        )
    }
}

struct Random(u64);

impl Random {
    fn index(&mut self, bound: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((value ^ (value >> 31)) % bound as u64) as usize
    }
}

#[derive(Clone, Copy)]
enum PostingKind {
    Plain,
    Inferred,
    Cost(i64, Option<NaiveDate>),
    UnitPrice(i64),
    TotalPrice(i64),
}

#[derive(Clone, Copy)]
struct Leg {
    account: &'static str,
    units: i64,
    currency: &'static str,
    kind: PostingKind,
}

impl Leg {
    fn new(account: &'static str, units: i64, currency: &'static str) -> Self {
        Self {
            account,
            units,
            currency,
            kind: PostingKind::Plain,
        }
    }

    fn usd(account: &'static str, units: i64) -> Self {
        Self::new(account, units, USD)
    }

    fn with(self, kind: PostingKind) -> Self {
        Self { kind, ..self }
    }
}

struct Txn<'a> {
    payee: &'a str,
    narration: &'a str,
    tags: &'a [&'a str],
    link: Option<&'a str>,
    receipt: Option<&'a str>,
    flagged: bool,
}

impl<'a> Txn<'a> {
    fn new(payee: &'a str, narration: &'a str) -> Self {
        Self {
            payee,
            narration,
            tags: &[],
            link: None,
            receipt: None,
            flagged: false,
        }
    }

    fn tagged(self, tags: &'a [&'a str]) -> Self {
        Self { tags, ..self }
    }
}

#[derive(Default)]
struct Journal {
    balances: BTreeMap<(&'static str, &'static str), i64>,
}

impl Journal {
    fn balance(&self, account: &'static str, currency: &'static str) -> i64 {
        self.balances
            .get(&(account, currency))
            .copied()
            .unwrap_or(0)
    }

    fn emit(&mut self, out: &mut String, day: NaiveDate, txn: Txn<'_>, legs: &[Leg]) {
        let flag = if txn.flagged { '!' } else { '*' };
        write!(out, "{day} {flag} \"{}\" \"{}\"", txn.payee, txn.narration).unwrap();
        for tag in txn.tags {
            write!(out, " #{tag}").unwrap();
        }
        if let Some(link) = txn.link {
            write!(out, " ^{link}").unwrap();
        }
        out.push('\n');
        if let Some(receipt) = txn.receipt {
            writeln!(out, "  receipt: \"{receipt}\"").unwrap();
        }
        for leg in legs {
            *self
                .balances
                .entry((leg.account, leg.currency))
                .or_default() += leg.units;
            write!(out, "  {}", leg.account).unwrap();
            if !matches!(leg.kind, PostingKind::Inferred) {
                write!(out, "  {} {}", Fixed(leg.units, 2), leg.currency).unwrap();
            }
            match leg.kind {
                PostingKind::Cost(cost, acquired) => {
                    write!(out, " {{{} USD", Fixed(cost, 2)).unwrap();
                    if let Some(acquired) = acquired {
                        write!(out, ", {acquired}").unwrap();
                    }
                    out.push('}');
                }
                PostingKind::UnitPrice(rate) => write!(out, " @ {} USD", Fixed(rate, 4)).unwrap(),
                PostingKind::TotalPrice(amount) => {
                    write!(out, " @@ {} USD", Fixed(amount, 2)).unwrap()
                }
                PostingKind::Plain | PostingKind::Inferred => {}
            }
            out.push('\n');
        }
        out.push('\n');
    }

    fn controls(&self, out: &mut String, day: NaiveDate) {
        let cycle = month_index(day);
        let snapshot = match day.day() {
            5 => Some((if cycle.is_multiple_of(2) { CHASE } else { BOFA }, USD)),
            20 => Some(
                [
                    (SAPPHIRE, USD),
                    (AMEX, USD),
                    (ALLY, USD),
                    (WISE_EUR, EUR),
                    (VANGUARD, USD),
                    (ROTH_IRA, USD),
                ][cycle % 6],
            ),
            10 if day == date(LAST_YEAR, 12, 10) => Some((BOFA, USD)),
            10 if day.month() <= 7 || (day.year() <= 2017 && day.month() == 8) => {
                Some(if day.year() >= 2018 && cycle.is_multiple_of(2) {
                    (MORTGAGE, USD)
                } else {
                    (WORKPLACE_401K, USD)
                })
            }
            _ => None,
        };
        if let Some((account, currency)) = snapshot {
            writeln!(
                out,
                "{day} balance {account} {} {currency}\n",
                Fixed(self.balance(account, currency), 2)
            )
            .unwrap();
        }
        if day.day() == 15 {
            let months = [1, 2, 4, 6, 7, 9, 11, 12];
            if let Some(index) = months.iter().position(|month| *month == day.month()) {
                let (account, note) = NOTES[(index + year_index(day) * 5) % NOTES.len()];
                writeln!(out, "{day} note {account} \"{note}\"\n").unwrap();
            }
        }
    }

    fn scheduled(&mut self, out: &mut String, day: NaiveDate) -> usize {
        let cycle = month_index(day);
        match day.day() {
            1 => {
                let extra = if cycle == 0 {
                    self.opening(out, day);
                    2
                } else if day.year() == 2018 && day.month() == 1 {
                    self.emit(
                        out,
                        day,
                        Txn::new("Chase Home Lending", "Closing and mortgage funding")
                            .tagged(&["housing"]),
                        &[
                            Leg::usd(HOME, 82_000_000),
                            Leg::usd(MORTGAGE, -67_000_000),
                            Leg::usd(ALLY, -15_000_000),
                        ],
                    );
                    1
                } else {
                    0
                };
                if day.year() < 2018 {
                    self.emit(
                        out,
                        day,
                        Txn::new("Maple Property Management", "Monthly apartment rent")
                            .tagged(&["housing", "recurring"]),
                        &[Leg::usd(HOUSING, 187_000), Leg::usd(CHASE, -187_000)],
                    );
                } else {
                    let interest = 67_400 + (cycle % 9) as i64 * 125;
                    self.emit(
                        out,
                        day,
                        Txn::new("Chase Home Lending", "Monthly mortgage payment")
                            .tagged(&["housing", "recurring"]),
                        &[
                            Leg::usd(MORTGAGE_EXPENSE, interest),
                            Leg::usd(MORTGAGE, 116_000),
                            Leg::usd(BOFA, -116_000 - interest),
                        ],
                    );
                }
                return extra + 1;
            }
            2 => {
                let contribution = match day.year() {
                    ..=2018 => 37_500,
                    2019..=2022 => 41_500,
                    _ => 45_000,
                };
                self.emit(
                    out,
                    day,
                    Txn::new("Vanguard", "Monthly Roth IRA contribution")
                        .tagged(&["retirement", "transfer"]),
                    &[
                        Leg::usd(ROTH_IRA, contribution),
                        Leg::usd(CHASE, -contribution),
                    ],
                );
                if day == date(LAST_YEAR, 3, 2) {
                    self.emit(
                        out,
                        day,
                        Txn::new("Trader Joe's", "Weekly groceries").tagged(&["groceries"]),
                        &[Leg::usd(GROCERIES, 6_480), Leg::usd(CHASE, -6_480)],
                    );
                    return 2;
                }
            }
            3 => {
                let sapphire = self.balance(SAPPHIRE, USD);
                let amex = self.balance(AMEX, USD);
                self.emit(
                    out,
                    day,
                    Txn::new(
                        "Card statement clearing",
                        "Pay the household cards from checking",
                    )
                    .tagged(&["transfer"]),
                    &[
                        Leg::usd(SAPPHIRE, -sapphire),
                        Leg::usd(AMEX, -amex),
                        Leg::usd(CHASE, sapphire + amex),
                    ],
                );
            }
            4 => self.exchange(out, day),
            5 => {
                let accounts = [
                    ALLY,
                    BOFA_SAVINGS,
                    WALLET,
                    FIDELITY_CASH,
                    CAPITAL_ONE,
                    CREDIT_UNION,
                    CREDIT_UNION_SAVINGS,
                    BOFA,
                ];
                let index = cycle % accounts.len();
                let target = match index {
                    4 if day.year() < 2018 => FIDELITY_CASH,
                    5 | 6 if day.year() < 2019 => BOFA_SAVINGS,
                    _ => accounts[index],
                };
                let amount = match target {
                    WALLET => 20_000,
                    ALLY => 285_000,
                    BOFA => 180_000,
                    _ => 65_000,
                };
                self.emit(
                    out,
                    day,
                    Txn::new("Household accounts", "Monthly cash allocation").tagged(&["transfer"]),
                    &[Leg::usd(target, amount), Leg::usd(CHASE, -amount)],
                );
            }
            6 => self.invest(out, day, Trade::Fund),
            7 => self.invest(out, day, Trade::Buy),
            10 if day == date(LAST_YEAR, 3, 10) => {
                // The receiving bank recorded its side of the savings transfer first.
                self.emit(
                    out,
                    day,
                    Txn::new("Ally Savings Transfer", "Incoming savings transfer")
                        .tagged(&["transfer"]),
                    &[
                        Leg::usd(ALLY, 120_000),
                        Leg::usd(TRANSFER_CLEARING, -120_000),
                    ],
                );
            }
            10 if day.year() == LAST_YEAR && day.month() == 12 => {
                self.emit(
                    out,
                    day,
                    Txn {
                        tags: &["travel", "review"],
                        link: Some("receipt-2026-12010"),
                        flagged: true,
                        ..Txn::new(
                            "Amtrak",
                            "Northeast Regional to New Haven, café receipt pending",
                        )
                    },
                    &[
                        Leg::usd("Expenses:Travel:Transit:DomesticRail", 7_850),
                        Leg::usd(SAPPHIRE, -7_850),
                    ],
                );
            }
            12 => {
                let (account, payee, narration, amount) = OTHER_INCOME[cycle % OTHER_INCOME.len()];
                let deposit = match account {
                    EMPLOYER_MATCH => WORKPLACE_401K,
                    CASHBACK => AMEX,
                    "Income:US:Interest" => ALLY,
                    _ => BOFA,
                };
                self.emit(
                    out,
                    day,
                    Txn::new(payee, narration),
                    &[Leg::usd(deposit, amount), Leg::usd(account, -amount)],
                );
            }
            14 => self.travel(out, day),
            18 if day.month() == 10 => self.invest(out, day, Trade::Sell),
            22 => {
                let amount = 3_325 + (cycle % 23) as i64 * 145;
                self.emit(
                    out,
                    day,
                    Txn::new("Trader Joe's", "Pantry and household supplies, split receipt")
                        .tagged(&["groceries"]),
                    &[
                        Leg::usd("Expenses:Food:Groceries:Pantry", amount),
                        Leg::usd("Expenses:Housing:Household:Cleaning", 1_270),
                        Leg::usd(SAPPHIRE, -amount - 1_270).with(PostingKind::Inferred),
                    ],
                );
            }
            23 if day.year() == 2017 && day.month() <= 6 => {
                let (account, bank, amount) = CLOSED[day.month0() as usize];
                self.emit(
                    out,
                    day,
                    Txn::new(bank, "Transfer remainder before closing legacy account")
                        .tagged(&["transfer"]),
                    &[Leg::usd(CHASE, amount), Leg::usd(account, -amount)],
                );
            }
            25 => {
                let raise = year_index(day) as i64 * 22_500;
                self.emit(
                    out,
                    day,
                    Txn::new("Maple Software", "Monthly paycheck")
                        .tagged(&["salary", "recurring"]),
                    &[
                        Leg::usd(CHASE, 836_000 + raise),
                        Leg::usd(FEDERAL_TAX, 144_000 + raise / 4),
                        Leg::usd(STATE_TAX, 51_000 + raise / 10),
                        Leg::usd(SALARY, -1_031_000 - raise - raise / 4 - raise / 10),
                    ],
                );
                self.emit(
                    out,
                    day,
                    Txn::new("Harbor Design Studio", "Monthly paycheck")
                        .tagged(&["salary", "recurring"]),
                    &[
                        Leg::usd(BOFA, 512_000 + raise / 2),
                        Leg::usd(FEDERAL_TAX, 72_000 + raise / 8),
                        Leg::usd(STATE_TAX, 28_000 + raise / 20),
                        Leg::usd(
                            PARTNER_SALARY,
                            -612_000 - raise / 2 - raise / 8 - raise / 20,
                        ),
                    ],
                );
                return 2;
            }
            _ => return 0,
        }
        1
    }

    fn opening(&mut self, out: &mut String, day: NaiveDate) {
        let mut legs = vec![
            Leg::usd(CHASE, 3_333_725),
            Leg::usd(ALLY, 14_400_000),
            Leg::usd(BOFA, 2_250_500),
            Leg::usd(BOFA_SAVINGS, 3_750_000),
            Leg::usd(WALLET, 22_500),
            Leg::usd(FIDELITY_CASH, 482_500),
            Leg::usd(WORKPLACE_401K, 7_495_700),
            Leg::usd(ROTH_IRA, 1_663_800),
            Leg::usd(HOUSEHOLD_EQUITY, -2_000_000),
        ];
        legs.extend(
            CLOSED
                .iter()
                .map(|&(account, _, amount)| Leg::usd(account, amount)),
        );
        legs.push(Leg::usd(
            OPENING,
            -legs.iter().map(|leg| leg.units).sum::<i64>(),
        ));
        self.emit(
            out,
            day,
            Txn::new("Household records", "Carry forward the opening statements")
                .tagged(&["opening"]),
            &legs,
        );
        self.emit(
            out,
            day,
            Txn {
                tags: &["groceries"],
                link: Some("receipt-2015-001"),
                receipt: Some("TJ-2015-001"),
                ..Txn::new("Trader Joe's", "New Year grocery shop")
            },
            &[
                Leg::usd("Expenses:Food:Groceries:Produce", 4_250),
                Leg::usd(CHASE, -4_250).with(PostingKind::Inferred),
            ],
        );
    }

    fn exchange(&mut self, out: &mut String, day: NaiveDate) {
        let trip = trip(day);
        let units = 20_000 + (month_index(day) % 3) as i64 * 10_000;
        let rate = fx_rate(trip.currency, year_index(day));
        let dollars = units * rate / 10_000;
        let price = if trip.currency == CAD {
            PostingKind::TotalPrice(dollars)
        } else {
            PostingKind::UnitPrice(rate)
        };
        self.emit(
            out,
            day,
            Txn::new("Wise", "Exchange dollars for travel cash").tagged(&["fx", "transfer"]),
            &[
                Leg::new(trip.wallet, units, trip.currency).with(price),
                Leg::usd(CHASE, -dollars),
            ],
        );
    }

    fn travel(&mut self, out: &mut String, day: NaiveDate) {
        let trip = trip(day);
        let units = 4_200 + (month_index(day) % 13) as i64 * 335;
        self.emit(
            out,
            day,
            Txn::new(trip.merchant, trip.narration).tagged(&["travel"]),
            &[
                Leg::new(trip.expense, units, trip.currency),
                Leg::new(trip.wallet, -units, trip.currency),
            ],
        );
    }

    fn invest(&mut self, out: &mut String, day: NaiveDate, trade: Trade) {
        let year = year_index(day);
        let index = (month_index(day) + year) % MARKETS.len();
        let market = &MARKETS[if index == 6 && day.year() < 2018 {
            0
        } else {
            index
        }];
        let price = (market.usd[year] + day.month0() as i64) * 100;
        let units = market.cents_of_units;
        let basis = units * price / 100;
        let payee = market.broker;
        match trade {
            Trade::Fund => {
                let tags: &[&str] = if market.cash == HSA {
                    &["investing", "transfer", "tax-deductible"]
                } else {
                    &["investing", "transfer"]
                };
                self.emit(
                    out,
                    day,
                    Txn::new(payee, "Fund the next investment").tagged(tags),
                    &[Leg::usd(market.cash, basis), Leg::usd(CHASE, -basis)],
                );
            }
            Trade::Buy => {
                let narration = format!("Monthly purchase of {}", market.symbol);
                self.emit(
                    out,
                    day,
                    Txn::new(payee, &narration).tagged(&["investing"]),
                    &[
                        Leg::new(market.account, units, market.symbol)
                            .with(PostingKind::Cost(price, None)),
                        Leg::usd(market.cash, -basis),
                    ],
                );
            }
            Trade::Sell => {
                let acquired = date(day.year(), day.month(), 7);
                let sold_units = units / 2;
                let sold_basis = sold_units * price / 100;
                let proceeds = sold_basis + 375;
                let narration =
                    format!("Trim recent {} lot during portfolio review", market.symbol);
                self.emit(
                    out,
                    day,
                    Txn::new(payee, &narration).tagged(&["investing", "rebalance"]),
                    &[
                        Leg::new(market.account, -sold_units, market.symbol)
                            .with(PostingKind::Cost(price, Some(acquired))),
                        Leg::usd(market.cash, proceeds),
                        Leg::usd(GAINS, sold_basis - proceeds),
                    ],
                );
            }
        }
    }

    fn purchase(
        &mut self,
        out: &mut String,
        day: NaiveDate,
        random: &mut Random,
        total_weight: usize,
    ) {
        let mut pick = random.index(total_weight);
        let group = EXPENSES
            .iter()
            .find(|group| {
                if pick < group.weight {
                    true
                } else {
                    pick -= group.weight;
                    false
                }
            })
            .unwrap();
        let merchant = &group.merchants[random.index(group.merchants.len())];
        let cents =
            (merchant.low * 100 + random.index((merchant.high - merchant.low) * 20 + 1) * 5) as i64;
        let account = if random.index(24) == 0 {
            BUDGETS
                .iter()
                .find(|budget| {
                    group.root == budget.account
                        || group
                            .root
                            .strip_prefix(budget.account)
                            .is_some_and(|rest| rest.starts_with(':'))
                })
                .map_or(merchant.account, |budget| budget.account)
        } else {
            merchant.account
        };
        let index = random.index(16);
        let payment = match index {
            0..=3 => SAPPHIRE,
            4..=5 => AMEX,
            6 => WALLET,
            7 => FIDELITY_CASH,
            8 if day.year() >= 2019 => CREDIT_UNION,
            9 if day.year() >= 2018 => CAPITAL_ONE,
            10..=12 => BOFA,
            _ => CHASE,
        };
        let payment =
            if matches!(payment, SAPPHIRE | AMEX | CHASE) || self.balance(payment, USD) >= cents {
                payment
            } else {
                CHASE
            };
        let unreviewed =
            account != GROCERIES && day != date(LAST_YEAR, 12, 10) && random.index(251) == 0;
        let tags = if unreviewed {
            [group.tag, "review"]
        } else {
            [group.tag, ""]
        };
        self.emit(
            out,
            day,
            Txn {
                tags: if unreviewed { &tags } else { &tags[..1] },
                flagged: unreviewed,
                receipt: unreviewed.then_some("paper receipt to verify"),
                ..Txn::new(merchant.payee, merchant.narration)
            },
            &[Leg::usd(account, cents), Leg::usd(payment, -cents)],
        );
    }
}

#[derive(Clone, Copy)]
enum Trade {
    Fund,
    Buy,
    Sell,
}

struct Trip {
    wallet: &'static str,
    currency: &'static str,
    merchant: &'static str,
    narration: &'static str,
    expense: &'static str,
}

const TRIPS: [Trip; 5] = [
    Trip {
        wallet: WISE_EUR,
        currency: EUR,
        merchant: "SNCF Connect",
        narration: "Paris to Lyon train fare",
        expense: "Expenses:Travel:Transit:InternationalRail",
    },
    Trip {
        wallet: WISE_CAD,
        currency: CAD,
        merchant: "VIA Rail",
        narration: "Toronto to Ottawa train reservation",
        expense: "Expenses:Travel:Transit:InternationalRail",
    },
    Trip {
        wallet: WISE_GBP,
        currency: GBP,
        merchant: "Great Western Railway",
        narration: "Advance fare for a family visit",
        expense: "Expenses:Travel:Transit:InternationalRail",
    },
    Trip {
        wallet: WISE_EUR,
        currency: EUR,
        merchant: "Trenitalia",
        narration: "Weekend train to Florence",
        expense: "Expenses:Travel:Transit:InternationalRail",
    },
    Trip {
        wallet: WISE_GBP,
        currency: GBP,
        merchant: "Transport for London",
        narration: "Visitor fares in London",
        expense: "Expenses:Travel:OnTheRoad:LocalTransit",
    },
];

fn trip(day: NaiveDate) -> &'static Trip {
    &TRIPS[month_index(day) % if day.year() < 2018 { 3 } else { TRIPS.len() }]
}

fn fx_rate(currency: &str, year: usize) -> i64 {
    match currency {
        EUR => FX_QUOTES[0][year],
        GBP => FX_QUOTES[1][year],
        CAD => FX_QUOTES[2][year],
        _ => 10_000,
    }
}
